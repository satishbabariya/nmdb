/// The answer to a query, and each new one.
public typealias LiveSequence<Value> = AsyncThrowingStream<Value, any Error>

/// A question to a database whose answer can change.
struct LiveSource<Value: Sendable>: Sendable {
    /// Two sources with the same key have the same answer.
    let key: AnyHashableSendable
    let request: @Sendable (Classes) throws -> [UInt8]
    let read: @Sendable (inout Input) throws -> Value

    /// Calls `receive` with the answer, and again each time that it is another one. It comes from another thread.
    func watch(_ database: Database, _ receive: @escaping @Sendable (Result<Value, any Error>) -> Void) -> Watch? {
        do {
            return database.watch(try request(database._classes)) { [read] answer in
                receive(Result {
                    var input = try answer.get()
                    return try read(&input)
                })
            }
        } catch {
            receive(.failure(error))
            return nil
        }
    }

    func now(_ database: Database) throws -> Value {
        var input = try database._read(try request(database._classes))
        return try read(&input)
    }
}

struct AnyHashableSendable: Hashable, @unchecked Sendable {
    private let value: AnyHashable

    init(_ value: some Hashable & Sendable) {
        self.value = AnyHashable(value)
    }
}

private struct FindKey<ID: Hashable & Sendable>: Hashable, Sendable {
    let type: ObjectIdentifier
    let id: ID
}

extension LiveSource {
    static func objects<T>(_ query: Query<T>) -> Self where Value == [T] {
        LiveSource(
            key: AnyHashableSendable(query),
            request: { try Request.query(Request.rows, query, $0) },
            read: { try $0.objects() }
        )
    }

    static func count<T>(_ query: Query<T>) -> Self where Value == Int {
        LiveSource(
            key: AnyHashableSendable(query),
            request: { try Request.query(Request.count, query, $0) },
            read: { Int(try $0.number(UInt64.self)) }
        )
    }

    static func object<T: DatabaseModel>(_ type: T.Type, _ id: T.ID) -> Self where Value == T? {
        LiveSource(
            key: AnyHashableSendable(FindKey(type: ObjectIdentifier(type), id: id)),
            request: { try Request.find(T.self, id, $0) },
            read: { try $0.objects().first }
        )
    }
}

extension Database {
    /// The objects that a query finds, and again each time that they change, by this program or another one.
    ///
    /// ```swift
    /// for try await pinned in database.live(Note.filter { $0.isPinned }) { … }
    /// ```
    ///
    /// If the changes come faster than the loop, only the newest objects count. The loop throws when the database is closed.
    /// A view follows the objects with ``Live``.
    public func live<T>(_ query: Query<T>) -> LiveSequence<[T]> {
        sequence(.objects(query))
    }

    /// As ``Reads/count(_:)``, and again each time that the number changes.
    public func liveCount<T>(_ query: Query<T>) -> LiveSequence<Int> {
        sequence(.count(query))
    }

    /// The object with this `id`, and again each time that it changes. It is `nil` as long as there is none.
    public func live<T: DatabaseModel>(_ type: T.Type, _ id: T.ID) -> LiveSequence<T?> {
        sequence(.object(type, id))
    }

    private func sequence<Value>(_ source: LiveSource<Value>) -> LiveSequence<Value> {
        LiveSequence(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let watch = source.watch(self) { answer in
                switch answer {
                case .success(let value): continuation.yield(value)
                case .failure(let error): continuation.finish(throwing: error)
                }
            }
            // The watch exists as long as this function.
            continuation.onTermination = { _ in withExtendedLifetime(watch) {} }
        }
    }
}
