# nmdb for Swift

A struct is a class of objects in the database, a closure is a condition, and a view follows what it shows.

```swift
import Nmdb
import SwiftUI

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

@main
struct NotesApp: App {
    let database = try! Database(.documentsDirectory.appending(path: "notes.nmdb"), Note.self)

    var body: some Scene {
        WindowGroup { NotesView().database(database) }
    }
}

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
```

The view is drawn again when the notes change, by this code, by another thread or by another program. Nothing has to tell it.

## Reading and writing

```swift
let work = Folder(name: "Work")
try await database.write { tx in
    try tx.put(work)                                    // adds it, or takes the place of the one with its id
    try tx.put(Note(title: "Milk", folder: work.link))
    try tx.delete(Note.filter { $0.created < lastYear })
}

let note = try database.find(Note.self, id)
let pinned = try database.fetch(Note.filter { $0.isPinned && $0.folder.linked.name == "Work" }.limit(10))
let count = try database.count(Note.all)

for try await pinned in database.live(Note.filter { $0.isPinned }) { … }    // without SwiftUI
```

- **Objects are copies.** A `Note` stays as it is when the database changes, and any thread can have it. So a change of it is only saved by
  `put` or `update`, which write only the properties that are not the same.
- **A write is all or nothing.** If the closure throws, nothing has changed. In an `async` function, the write is in another thread.
- **A read is fast enough for the main thread** if it returns what a screen shows. A query for everything in a large file is not.
- **One file has one `Database`,** which all threads use. It stays open as long as something uses it.

## What a struct can have

- `Int`, `Int64`, `Int32`, `Int16`, `Bool`, `Float`, `Double`, `String`, `Data`, `Date`, `UUID` and `Decimal`, or an optional one
- An enum with a raw value: `enum Color: String, DatabaseValue { case red, blue }`
- `LinkTo<Folder>?`, a link to another object. It has the `id` of the object, and is `nil` if the object is deleted.
- A struct with `@Part`, which is optional. It is deleted with the object that has it.
- An `Array` or a `Dictionary` with texts as keys, of these, or a `Set`, but not of parts. Links and parts in it are not optional.

`id` is the primary key: an `Int`, a `String` or a `UUID`. `@Index` makes queries for equal values fast, and `@FullText` finds words.

If a property is added, goes away or gets another name (`@OldName("name") var title: String`), open the database with a higher `version`. Other
properties keep their values.

## How to build it

The package is not published yet, and has no library in it. `build.sh` makes one, and needs [Rust](https://rustup.rs) and Xcode:

```
swift/build.sh        # for macOS, iOS and the simulator, or only for those that you name
swift test
```

Then add the directory of this repository as a local package in Xcode. It needs iOS 16 or macOS 13. On Linux it works without the part for
SwiftUI.
