// The examples of `swift/README.md`. The structs are in another one, so that they can have the names of those in `Models.swift`.

import Foundation
import Nmdb
import XCTest

#if canImport(SwiftUI)
import SwiftUI
#endif

enum Guide {
    @Model
    struct Folder {
        var id = UUID()
        var name: String
    }

    @Model
    struct Note {
        var id = UUID()
        @Index var title: String
        var isPinned = false
        var created = Date()
        var folder: LinkTo<Folder>?
        var tags: Set<String> = []
    }

    #if canImport(SwiftUI)
    struct NotesView: View {
        @Live(Note.filter { !$0.tags.contains("done") }.sorted { $0.created.descending }) var notes
        @Environment(\.database) var database

        var body: some View {
            List(notes) { note in
                Button(note.title) {
                    Task { try await database?.write { try $0.update(Note.self, note.id) { $0.isPinned.toggle() } } }
                }
            }
        }
    }
    #endif
}

final class GuideTests: XCTestCase {
    func testTheExamplesWork() async throws {
        typealias Folder = Guide.Folder
        typealias Note = Guide.Note
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("nmdb-\(UUID().uuidString).nmdb")
        let database = try Database(file, Note.self, inMemory: true)
        let lastYear = Date(timeIntervalSinceNow: -365 * 86400)
        let old = Note(title: "Old", created: Date(timeIntervalSince1970: 0))
        try await database.write { try $0.put(old) }

        let work = Folder(name: "Work")
        try await database.write { tx in
            try tx.put(work)
            try tx.put(Note(title: "Milk", folder: work.link))
            try tx.delete(Note.filter { $0.created < lastYear })
        }

        XCTAssertNil(try database.find(Note.self, old.id))
        let milk = try XCTUnwrap(database.fetch(Note.all).first)
        try await database.write { try $0.update(Note.self, milk.id) { $0.isPinned.toggle() } }
        let pinned = try database.fetch(Note.filter { $0.isPinned && $0.folder.linked.name == "Work" }.limit(10))
        XCTAssertEqual(pinned.map(\.title), ["Milk"])
        XCTAssertEqual(try database.count(Note.all), 1)
        var live = database.live(Note.filter { $0.isPinned }).makeAsyncIterator()
        let first = try await live.next()
        XCTAssertEqual(first?.map(\.title), ["Milk"])
    }
}
