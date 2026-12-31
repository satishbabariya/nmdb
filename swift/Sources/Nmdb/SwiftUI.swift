#if canImport(SwiftUI)
import SwiftUI

/// What a query finds, in a view. The view is drawn again when that changes, by this program or another one.
///
/// ```swift
/// struct NotesView: View {
///     @Live(Note.filter { !$0.isDone }.sorted { $0.created.descending }) var notes
///
///     var body: some View {
///         List(notes) { note in Text(note.title) }
///     }
/// }
///
/// NotesView().database(database)
/// ```
///
/// `$notes` is the error, if there is one.
@MainActor
@propertyWrapper
public struct Live<Value: Sendable>: DynamicProperty {
    @Environment(\.database) private var database
    @StateObject private var state = LiveState<Value>()
    private let source: LiveSource<Value>
    private let empty: Value

    /// The objects that a query finds.
    public init<T>(_ query: Query<T>) where Value == [T] {
        source = .objects(query)
        empty = []
    }

    /// How many objects a query finds.
    public init<T>(count query: Query<T>) where Value == Int {
        source = .count(query)
        empty = 0
    }

    /// The object with this `id`, or `nil` if there is none.
    public init<T: DatabaseModel>(_ type: T.Type, _ id: T.ID) where Value == T? {
        source = .object(type, id)
        empty = nil
    }

    public var wrappedValue: Value { state.value ?? empty }

    /// The error of the query, or that the view has no database.
    public var projectedValue: (any Error)? { state.error }

    public nonisolated func update() {
        MainActor.assumeIsolated {
            state.follow(source, database)
        }
    }
}

@MainActor
private final class LiveState<Value: Sendable>: ObservableObject {
    private(set) var value: Value?
    private(set) var error: (any Error)?
    private var followed: (key: AnyHashableSendable, database: ObjectIdentifier)?
    private var watch: Watch?
    /// Answers for an older query do not count.
    private var generation = 0

    /// Reads the answer at once, so the first picture of the view has it, and follows its changes.
    func follow(_ source: LiveSource<Value>, _ database: Database?) {
        guard let database else {
            followed = nil
            watch = nil
            generation += 1
            value = nil
            error = DatabaseError(.notAllowed, "The view has no database. One above it needs .database(…)")
            return
        }
        if let followed, followed == (source.key, ObjectIdentifier(database)) { return }
        followed = (source.key, ObjectIdentifier(database))
        generation += 1
        let generation = generation
        // If the new query fails, the view must not have the objects of the old one.
        value = nil
        set(Result { try source.now(database) })
        watch = source.watch(database) { [weak self] answer in
            DispatchQueue.main.async {
                guard let self, self.generation == generation else { return }
                self.objectWillChange.send()
                self.set(answer)
            }
        }
    }

    private func set(_ answer: Result<Value, any Error>) {
        switch answer {
        case .success(let value):
            self.value = value
            error = nil
        case .failure(let error):
            self.error = error
        }
    }
}

private struct DatabaseEnvironmentKey: EnvironmentKey {
    static let defaultValue: Database? = nil
}

extension EnvironmentValues {
    /// The database of the views, for ``Live`` and for writes.
    public var database: Database? {
        get { self[DatabaseEnvironmentKey.self] }
        set { self[DatabaseEnvironmentKey.self] = newValue }
    }
}

extension View {
    /// The database for ``Live`` in this view and those in it.
    public func database(_ database: Database) -> some View {
        environment(\.database, database)
    }
}
#endif
