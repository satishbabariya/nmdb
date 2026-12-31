#if canImport(SwiftUI)
import Nmdb
import SwiftUI
import XCTest

@MainActor
private final class Seen {
    var titles: [String] = []
    var count = 0
}

private struct NotesView: View {
    @Live(Note.filter { $0.isPinned }.sorted { $0.title.ascending }) var notes
    @Live(count: Note.all) var count
    let seen: Seen

    var body: some View {
        seen.titles = notes.map(\.title)
        seen.count = count
        return Text(seen.titles.joined())
    }
}

final class ViewTests: XCTestCase {
    /// A view has the objects from its first picture, and is drawn again when they change.
    @MainActor
    func testAViewFollowsTheChanges() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("nmdb-\(UUID().uuidString).nmdb")
        let database = try Database(file, Note.self, inMemory: true)
        try await database.write { _ = try $0.put(Note(id: 1, title: "a", isPinned: true)) }

        let seen = Seen()
        let view = NotesView(seen: seen).database(database)
        #if os(macOS)
        let host = NSHostingView(rootView: view)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: [], backing: .buffered, defer: false)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        #else
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        window.rootViewController = UIHostingController(rootView: view)
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        #endif
        XCTAssertEqual(seen.titles, ["a"])
        XCTAssertEqual(seen.count, 1)

        try await database.write { tx in
            try tx.put(Note(id: 2, title: "b", isPinned: true))
            try tx.put(Note(id: 3, title: "c"))
        }
        for _ in 0..<1000 where seen.titles != ["a", "b"] || seen.count != 3 {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(seen.titles, ["a", "b"])
        XCTAssertEqual(seen.count, 3)
        withExtendedLifetime(window) {}
    }
}
#endif
