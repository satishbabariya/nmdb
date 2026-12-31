import CNmdb
import Foundation

/// An open database. All threads can use it. A program opens a file once, and keeps it open.
///
/// ```swift
/// let database = try Database(url, Note.self)
/// try database.write { try $0.put(Note(title: "Milk")) }
/// let pinned = try database.fetch(Note.filter { $0.isPinned })
/// ```
public final class Database: Reads, Sendable {
    public let _classes: Classes
    private let number: UInt64

    /// Opens a database. The file is made if there is none.
    ///
    /// - Parameters:
    ///   - models: The models of the objects. Those that they have links to or parts of come with them.
    ///   - version: The version of the models. It must be higher than before if a property changed.
    ///   - encryptionKey: 64 bytes with which the file is encrypted
    ///   - inMemory: The data is gone when the database is closed.
    public init(
        _ file: URL,
        _ models: any DatabaseModel.Type...,
        version: UInt64 = 0,
        encryptionKey: Data? = nil,
        inMemory: Bool = false
    ) throws {
        if let encryptionKey, encryptionKey.count != 64 {
            throw DatabaseError(.invalidArgument, "An encryption key has 64 bytes")
        }
        _classes = Classes(models)
        var settings = Output()
        settings.add(text: file.path)
        settings.add(byte: inMemory ? 1 : 0)
        settings.add(byte: encryptionKey != nil ? 1 : 0)
        if let encryptionKey {
            settings.bytes.append(contentsOf: encryptionKey)
        }
        settings.add(number: version)
        _classes.write(to: &settings)
        var number: UInt64 = 0
        _ = try Answer.of(settings.bytes) { nmdb_open($0, $1, &number, $2) }
        self.number = number
    }

    deinit {
        close()
    }

    /// Closes the file. That also happens when nothing uses the database any more. The functions of the database throw after this.
    public func close() {
        nmdb_close(number)
    }

    public func _read(_ request: [UInt8]) throws -> Input {
        Input(try Answer.of(request) { nmdb_read(number, $0, $1, $2) })
    }

    /// Runs `body` in a transaction. All changes are saved together, or none if `body` throws. Reads after this have the changes.
    ///
    /// This waits for other writes and for the disk. In an `async` function, the write is in another thread.
    public func write<Value>(_ body: (WriteTransaction) throws -> Value) throws -> Value {
        var result: Result<Value, any Error>?
        var bytes = nmdb_bytes()
        let isOk = withoutActuallyEscaping(body) { body in
            let call = WriteCall { [_classes] writer in
                let transaction = WriteTransaction(writer, _classes)
                defer { transaction.end() }
                do {
                    result = .success(try body(transaction))
                    return true
                } catch {
                    result = .failure(error)
                    return false
                }
            }
            return withExtendedLifetime(call) {
                nmdb_write(number, { context, writer in
                    Unmanaged<WriteCall>.fromOpaque(context!).takeUnretainedValue().body(writer!)
                }, Unmanaged.passUnretained(call).toOpaque(), &bytes)
            }
        }
        let answer = Answer(bytes)
        // What `body` threw comes first: the answer is only that it did not finish.
        if case .failure(let error) = result {
            throw error
        }
        guard isOk, let result else {
            throw DatabaseError(answer)
        }
        return try result.get()
    }

    /// Runs `body` in a transaction, in another thread. All changes are saved together, or none if `body` throws. Reads after this have the
    /// changes.
    public func write<Value: Sendable>(_ body: @escaping @Sendable (WriteTransaction) throws -> Value) async throws -> Value {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let write: ((WriteTransaction) throws -> Value) throws -> Value = self.write
                continuation.resume(with: Result { try write(body) })
            }
        }
    }

    /// Calls `receive` with the answer to a request, and again with each new one, in a thread of the library.
    func watch(_ request: [UInt8], _ receive: @escaping @Sendable (Result<Input, any Error>) -> Void) -> Watch {
        let receiver = Unmanaged.passRetained(Receiver(receive))
        let id = request.withUnsafeBufferPointer {
            nmdb_watch(number, $0.baseAddress, $0.count, { context, isOk, data, count in
                let answer = Answer(copying: UnsafeBufferPointer(start: data, count: count))
                let receiver = Unmanaged<Receiver>.fromOpaque(context!).takeUnretainedValue()
                receiver.receive(isOk ? .success(Input(answer)) : .failure(DatabaseError(answer)))
            }, { context in
                Unmanaged<Receiver>.fromOpaque(context!).release()
            }, receiver.toOpaque())
        }
        return Watch(database: self, number: number, id: id)
    }
}

/// The function of a write, for the library.
private final class WriteCall {
    let body: (OpaquePointer) -> Bool

    init(_ body: @escaping (OpaquePointer) -> Bool) {
        self.body = body
    }
}

/// The function for the answers of a watched request.
private final class Receiver {
    let receive: @Sendable (Result<Input, any Error>) -> Void

    init(_ receive: @escaping @Sendable (Result<Input, any Error>) -> Void) {
        self.receive = receive
    }
}

/// Something that follows the changes, until it is gone.
final class Watch: Sendable {
    /// The database stays open.
    private let database: Database
    private let number: UInt64
    private let id: UInt64

    init(database: Database, number: UInt64, id: UInt64) {
        self.database = database
        self.number = number
        self.id = id
    }

    deinit {
        nmdb_forget(number, id)
    }
}

/// A transaction of ``Database/write(_:)-(_)``. It is for the time and the thread of the function that gets it.
public final class WriteTransaction: Reads {
    public let _classes: Classes
    /// `nil` after the transaction
    private var writer: OpaquePointer?

    init(_ writer: OpaquePointer, _ classes: Classes) {
        self.writer = writer
        _classes = classes
    }

    func end() {
        writer = nil
    }

    private func current() throws -> OpaquePointer {
        guard let writer else {
            throw DatabaseError(.notAllowed, "The transaction has ended")
        }
        return writer
    }

    public func _read(_ request: [UInt8]) throws -> Input {
        let writer = try current()
        return Input(try Answer.of(request) { nmdb_writer_read(writer, $0, $1, $2) })
    }

    private enum Command {
        static let insert: UInt8 = 1
        static let update: UInt8 = 2
        static let put: UInt8 = 3
        static let delete: UInt8 = 4
        static let deleteWhere: UInt8 = 5
    }

    private func apply(_ command: Output) throws -> Input {
        let writer = try current()
        return Input(try Answer.of(command.bytes) { nmdb_writer_apply(writer, $0, $1, $2) })
    }

    private func save<T: DatabaseModel>(_ command: UInt8, _ object: T) throws -> Bool {
        var output = Output()
        output.add(byte: command)
        output.add(number: try _classes.number(of: T.self))
        object.writeProperties(to: &output)
        var input = try apply(output)
        return try input.number(UInt8.self) != 0
    }

    /// Adds an object. Fails if there is one with its `id`.
    public func insert<T: DatabaseModel>(_ object: T) throws {
        _ = try save(Command.insert, object)
    }

    /// Saves an object, which takes the place of the one with its `id` if there is one. True if there was none.
    @discardableResult
    public func put<T: DatabaseModel>(_ object: T) throws -> Bool {
        try save(Command.put, object)
    }

    /// Saves an object that is there already. Fails if there is none with its `id`.
    public func update<T: DatabaseModel>(_ object: T) throws {
        _ = try save(Command.update, object)
    }

    /// Changes the object with this `id`. Returns `nil`, and does nothing, if there is none.
    ///
    /// ```swift
    /// try database.write { try $0.update(Note.self, id) { $0.isPinned.toggle() } }
    /// ```
    @discardableResult
    public func update<T: DatabaseModel>(_ type: T.Type, _ id: T.ID, _ change: (inout T) throws -> Void) throws -> T? {
        guard var object = try find(type, id) else { return nil }
        try change(&object)
        guard object.id == id else {
            throw DatabaseError(.notAllowed, "The id of an object cannot change")
        }
        try update(object)
        return object
    }

    /// Deletes the object with this `id`. False if there is none.
    @discardableResult
    public func delete<T: DatabaseModel>(_ type: T.Type, _ id: T.ID) throws -> Bool {
        var output = Output()
        output.add(byte: Command.delete)
        output.add(number: try _classes.number(of: type))
        id.write(to: &output)
        var input = try apply(output)
        return try input.number(UInt8.self) != 0
    }

    /// Deletes the object with the `id` of this one. False if there is none.
    @discardableResult
    public func delete<T: DatabaseModel>(_ object: T) throws -> Bool {
        try delete(T.self, object.id)
    }

    /// Deletes all objects that a query finds, and returns how many there were.
    @discardableResult
    public func delete<T>(_ query: Query<T>) throws -> Int {
        guard query.skipped == 0, query.limit == .max else {
            throw DatabaseError(.invalidArgument, "A query for objects to delete cannot have a limit")
        }
        var command = Output()
        command.bytes = try Request.query(Command.deleteWhere, query, _classes)
        var input = try apply(command)
        return Int(try input.number(UInt64.self))
    }
}
