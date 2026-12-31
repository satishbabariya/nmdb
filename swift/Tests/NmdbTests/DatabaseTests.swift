import Foundation
import Nmdb
import XCTest

final class DatabaseTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("nmdb-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: directory)
    }

    private func open() throws -> Database {
        try Database(directory.appendingPathComponent("notes.nmdb"), Note.self)
    }

    private func assertFails(
        _ kind: DatabaseError.Kind, line: UInt = #line, _ body: () throws -> Void
    ) {
        XCTAssertThrowsError(try body(), line: line) { XCTAssertEqual(($0 as? DatabaseError)?.kind, kind, line: line) }
    }

    func testObjectsComeBackAsTheyWere() throws {
        let work = Folder(id: 7, name: "Work")
        let note = Note(
            id: 1,
            title: "Milk \u{0} 🥛",
            isPinned: true,
            created: Date(timeIntervalSince1970: -1.75),
            size: -5,
            folder: work.link,
            folders: [LinkTo(8), LinkTo(7)],
            tags: ["b", "a"],
            counts: ["x": 1, "y": 2],
            place: Place(name: "Home", height: 1.5, corners: [Corner(x: 1), Corner(x: 2)]),
            places: [Place(name: "A"), Place(name: "B")],
            in: .blue
        )
        do {
            let database = try open()
            try database.write { tx in
                try tx.put(work)
                try tx.put(Folder(id: 8, name: "Home", parent: work.link))
                XCTAssertTrue(try tx.put(note))
                XCTAssertFalse(try tx.put(note))
            }
            XCTAssertEqual(try database.find(Note.self, 1), note)
            XCTAssertEqual(try database.find(note.folder), work)
            XCTAssertNil(try database.find(Note.self, 2))
            let changed = try database.write { tx in
                try tx.update(Note.self, 1) { note in
                    note.title = "Bread"
                    note.place = nil
                    note.places.reverse()
                    note.counts["x"] = nil
                    note.size = nil
                }
            }
            XCTAssertEqual(changed?.title, "Bread")
            XCTAssertEqual(try database.find(Note.self, 1), changed)
        }
        XCTAssertEqual(try open().fetch(Note.all).map(\.title), ["Bread"])
    }

    func testAllTypes() throws {
        let everything = Everything(
            small: -3,
            medium: .max,
            large: .min,
            float: 0.1,
            double: 0.1,
            decimal: Decimal(string: "12.5")!,
            data: Data([1, 0, 255]),
            color: nil,
            flag: true,
            dates: [Date(), nil, .distantPast, .distantFuture],
            texts: ["a": nil, "b": "c"],
            links: ["f": LinkTo(1)],
            parts: ["c": Corner(x: 4)],
            ids: [UUID(), UUID()]
        )
        let database = try Database(directory.appendingPathComponent("all.nmdb"), Everything.self)
        try database.write { tx in
            try tx.put(Folder(id: 1, name: "One"))
            try tx.put(everything)
        }
        XCTAssertEqual(try database.find(Everything.self, everything.id), everything)
        XCTAssertEqual(try database.count(Everything.filter { $0.decimal > 12 && $0.texts["b"] == "c" }), 1)
        XCTAssertEqual(try database.sum(Everything.all) { $0.decimal }, Decimal(string: "12.5")!)
        XCTAssertEqual(try database.average(Everything.all) { $0.decimal }, 12.5)
        // A dictionary keeps no link to an object that is gone.
        try database.write { _ = try $0.delete(Folder.self, 1) }
        XCTAssertEqual(try database.find(Everything.self, everything.id)?.links, [:])
    }

    func testConditions() throws {
        let database = try open()
        try database.write { tx in
            try tx.put(Folder(id: 1, name: "Work"))
            try tx.put(Folder(id: 2, name: "Home", parent: LinkTo(1)))
            try tx.put(Note(id: 1, title: "Milk", body: "buy fresh milk", isPinned: true, size: 3, folder: LinkTo(1), tags: ["a"]))
            try tx.put(Note(id: 2, title: "Bread", body: "bake it", size: 5, folder: LinkTo(2), counts: ["x": 9], any: "word"))
            try tx.put(Note(id: 3, title: "milky way", body: "stars", folders: [LinkTo(2)], places: [Place(name: "Sky", height: 9)]))
            try tx.put(Note(id: 4, created: Date(timeIntervalSince1970: 5), place: Place(name: "Sea", height: -2), in: .blue))
        }
        func check<C: ConditionConvertible>(_ expected: [Int], line: UInt = #line, _ condition: (Note.Columns) -> C) throws {
            XCTAssertEqual(try database.fetch(Note.filter(condition).sorted { $0.id.ascending }).map(\.id), expected, line: line)
        }
        try check([1]) { $0.isPinned }
        try check([2, 3, 4]) { !$0.isPinned }
        try check([1]) { $0.title.contains("ilk") && $0.isPinned }
        try check([1, 2]) { $0.title == "Bread" || $0.isPinned }
        try check([1, 3]) { $0.title.ignoringCase.hasPrefix("MILK") }
        try check([3, 4]) { $0.size == nil }
        try check([1, 2]) { $0.size != nil }
        try check([2]) { $0.size == 5 }
        try check([2]) { $0.size > 3 }
        try check([1, 4]) { $0.id.isOne(of: [1, 4, 9]) }
        try check([]) { $0.id.isOne(of: []) }
        try check([1]) { $0.folder.linked.name == "Work" }
        try check([2]) { $0.folder.linked.parent.linked.name == "Work" }
        try check([2]) { $0.folder == LinkTo(2) }
        try check([3, 4]) { $0.folder == nil }
        try check([3]) { $0.folders.any { $0.name == "Home" && $0.parent.linked.name == "Work" } }
        try check([3]) { $0.folders.contains(LinkTo(2)) }
        try check([1]) { $0.tags.contains("a") }
        try check([2, 3, 4]) { $0.tags.count() == 0 }
        try check([2]) { $0.counts["x"] > 8 }
        try check([1, 3, 4]) { $0.counts["x"] == nil }
        try check([1, 3, 4]) { $0.counts["x"] != 9 }
        try check([1, 2, 3, 4]) { $0.counts["x"].isOne(of: [nil, 9]) }
        try check([2]) { $0.counts.containsKey("x") }
        try check([4]) { $0.place.part.height < 0 }
        try check([1, 2, 3]) { $0.place.isMissing }
        try check([3]) { $0.places.any { $0.height >= 9 } }
        try check([2]) { $0.any == "word" }
        try check([4]) { $0.in == .blue }
        try check([4]) { $0.created > Date(timeIntervalSince1970: 0) }
        try check([1]) { $0.body.hasWords("milk fre*") }
        assertFails(.query) { _ = try database.count(Note.filter { note in note.folders.any { _ in note.isPinned } }) }

        let sorted = Note.sorted { $0.isPinned.descending.then($0.title.descending) }
        XCTAssertEqual(try database.fetch(sorted).map(\.id), [1, 3, 2, 4])
        XCTAssertEqual(try database.fetch(sorted.skip(1).limit(2)).map(\.id), [3, 2])
        XCTAssertEqual(try database.first(sorted)?.id, 1)
        XCTAssertNil(try database.first(sorted.limit(0)))
        XCTAssertEqual(try database.sum(Note.all) { $0.size }, 8)
        XCTAssertEqual(try database.average(Note.all) { $0.size }, 4)
        XCTAssertEqual(try database.max(Note.all) { $0.size }, 5)
        XCTAssertEqual(try database.min(Note.all) { $0.id }, 1)
        XCTAssertNil(try database.min(Note.filter { $0.id > 9 }) { $0.size })

        XCTAssertEqual(Note.filter { $0.title == "a" }, Note.filter { $0.title == "a" })
        XCTAssertNotEqual(Note.filter { $0.title == "a" }, Note.filter { $0.title == "b" })
    }

    private struct No: Error {}

    func testAWriteThatFailsChangesNothing() throws {
        let database = try open()
        try database.write { _ = try $0.put(Note(id: 1)) }
        XCTAssertThrowsError(try database.write { tx in
            try tx.delete(Note.all)
            XCTAssertEqual(try tx.count(Note.all), 0)
            XCTAssertEqual(try database.count(Note.all), 1)
            throw No()
        }) { XCTAssertTrue($0 is No) }
        assertFails(.duplicateKey) { try database.write { try $0.insert(Note(id: 1)) } }
        assertFails(.notFound) { try database.write { try $0.update(Note(id: 2)) } }
        assertFails(.notFound) { try database.write { _ = try $0.put(Note(id: 1, folder: LinkTo(9))) } }
        assertFails(.notAllowed) { try database.write { _ in try database.write { _ in } } }
        XCTAssertEqual(try database.fetch(Note.all), [Note(id: 1)])
        XCTAssertNil(try database.write { try $0.update(Note.self, 5) { $0.title = "x" } })
        XCTAssertTrue(try database.write { try $0.delete(Note(id: 1)) })
        XCTAssertFalse(try database.write { try $0.delete(Note.self, 1) })

        var kept: WriteTransaction?
        try database.write { kept = $0 }
        assertFails(.notAllowed) { _ = try kept!.count(Note.all) }
    }

    func testAClosedDatabaseIsAnError() async throws {
        let database = try open()
        database.close()
        assertFails(.notAllowed) { _ = try database.count(Note.all) }
        do {
            for try await _ in database.live(Note.all) { XCTFail("a closed database has no objects") }
            XCTFail("the loop ends with an error")
        } catch let error as DatabaseError {
            XCTAssertEqual(error.kind, .notAllowed)
        }
        let text = directory.appendingPathComponent("text")
        try Data("this is no database, only a text that is a bit longer".utf8).write(to: text)
        assertFails(.invalidFile) { _ = try Database(text, Note.self) }
    }

    func testTooManyValuesAreAnError() throws {
        let database = try open()
        assertFails(.tooLarge) { _ = try database.count(Note.filter { $0.size.isOne(of: (0...65535).map { Optional($0) }) }) }
    }

    func testALinkHasAKeyOfItsModel() throws {
        let link = LinkTo<PersonAfter>("x")
        let encoded = try JSONEncoder().encode(link)
        XCTAssertEqual(try JSONDecoder().decode(LinkTo<PersonAfter>.self, from: encoded), link)
        XCTAssertThrowsError(try JSONDecoder().decode(LinkTo<Folder>.self, from: encoded))
    }

    func testNamesCanBeUnusual() throws {
        let database = try Database(directory.appendingPathComponent("odd.nmdb"), Odd.self, inMemory: true)
        try database.write { _ = try $0.put(Odd(id: 1, state: .on)) }
        XCTAssertEqual(try database.fetch(Odd.all).map(\.state), [.on])
    }

    private func wait<Value: Equatable>(_ answers: inout LiveSequence<Value>.AsyncIterator, for expected: Value) async throws {
        while let answer = try await answers.next() {
            if answer == expected { return }
        }
        XCTFail("The answers ended without \(expected)")
    }

    func testLoopsFollowTheChanges() async throws {
        let database = try open()
        var pinned = database.live(Note.filter { $0.isPinned }.sorted { $0.id.ascending }).makeAsyncIterator()
        var count = database.liveCount(Note.all).makeAsyncIterator()
        var one = database.live(Note.self, 2).makeAsyncIterator()
        try await wait(&pinned, for: [])
        try await wait(&count, for: 0)
        try await wait(&one, for: nil)

        let first = Note(id: 1, isPinned: true)
        let second = Note(id: 2, isPinned: true)
        try await database.write { _ = try $0.put(first) }
        try await wait(&pinned, for: [first])
        // Another program does the same as this one.
        let other = try open()
        try await other.write { _ = try $0.put(second) }
        try await wait(&pinned, for: [first, second])
        try await wait(&one, for: second)
        try await wait(&count, for: 2)

        database.close()
        do {
            while try await count.next() != nil {}
            XCTFail("The loop ended without an error")
        } catch {
            XCTAssertEqual((error as? DatabaseError)?.kind, .notAllowed)
        }
    }

    func testManyTasksUseOneDatabase() async throws {
        let database = try open()
        try await withThrowingTaskGroup(of: Void.self) { group in
            for id in 0..<50 {
                group.addTask {
                    try await database.write { try $0.insert(Note(id: id)) }
                    let note = try database.find(Note.self, id)
                    XCTAssertEqual(note, Note(id: id))
                }
            }
            try await group.waitForAll()
        }
        XCTAssertEqual(try database.count(Note.all), 50)
    }

    func testAPropertyGetsANewNameAndTheFileIsEncrypted() throws {
        let file = directory.appendingPathComponent("people.nmdb")
        let key = Data(0..<64)
        try Database(file, PersonBefore.self, encryptionKey: key).write { _ = try $0.put(PersonBefore(id: "a", name: "Ada")) }
        assertFails(.schema) { _ = try Database(file, PersonAfter.self, encryptionKey: key) }
        let people = try Database(file, PersonAfter.self, version: 1, encryptionKey: key).fetch(PersonAfter.all)
        XCTAssertEqual(people, [PersonAfter(id: "a", fullName: "Ada", age: 0)])
        XCTAssertThrowsError(try Database(file, PersonAfter.self, version: 1))
    }
}
