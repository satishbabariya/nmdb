# nmdb for Kotlin

A data class is a class of objects in the database, a lambda is a condition, and a screen follows what it shows. It is for Android (8.0 or
later) and for programs on a computer.

```kotlin
@Model
data class Folder(@Key val id: UUID = UUID.randomUUID(), val name: String)

@Model
data class Note(
    @Key val id: UUID = UUID.randomUUID(),
    @Index val title: String,
    val pinned: Boolean = false,
    val created: Instant = Instant.now(),
    val folder: Link<Folder>? = null,
    val tags: Set<String> = emptySet(),
)

val database = Database.open(File(context.filesDir, "notes.nmdb"), NoteModel)

@Composable
fun Notes(database: Database) {
    val query = NoteModel.filter { !(tags contains "done") }.sorted { created.descending }
    val notes by remember(database, query) { database.live(query) }.collectAsState(emptyList())
    val scope = rememberCoroutineScope()

    LazyColumn {
        items(notes) { note ->
            TextButton({ scope.launch { database.write { update(NoteModel, note.id) { copy(pinned = !pinned) } } } }) {
                Text(note.title)
            }
        }
    }
}
```

KSP makes `NoteModel` from the class `Note`. The screen is drawn again when the notes change, by this code, by another thread or by another
program. Nothing has to tell it.

## Reading and writing

```kotlin
val work = Folder(name = "Work")
database.write {
    put(work)                                          // adds it, or takes the place of the one with its key
    put(Note(title = "Milk", folder = FolderModel.linkTo(work)))
    delete(NoteModel.filter { created less lastYear })
}

val note = database.find(NoteModel, id)
val pinned = database.fetch(NoteModel.filter { pinned and (folder.linked.name eq "Work") }.limit(10))
val count = database.count(NoteModel.all)
```

- **Objects are copies.** A `Note` stays as it is when the database changes, and any thread can have it. So a change is only saved by `put` or
  `update`, which write only the properties that are not the same.
- **A write is all or nothing.** If the lambda throws, nothing has changed. `write` is a suspending function that works in another thread, and
  `writeBlocking` works in this one.
- **A read is fast enough for the main thread** if it returns what a screen shows. A query for everything in a large file is not.
- **One file has one `Database`,** which all threads use.
- **Put a condition after `and` or `or` in parentheses,** unless it is a property alone. All such words have the same rank in Kotlin.

## What a data class can have

- `Long`, `Int`, `Short`, `Boolean`, `Float`, `Double`, `String`, `ByteArray`, `BigDecimal`, `java.time.Instant`, `java.util.UUID` and enums,
  or `null` too
- `Link<Folder>?`, a link to another object. It has the key of the object, and is `null` if the object is deleted.
- A data class with `@Part`, or `null`. It is deleted with the object that has it.
- A `List` or a `Map<String, …>` of these, or a `Set`, but not of parts. The collection cannot be `null`, and neither can links and parts in it.

`@Key` is the primary key: a `Long`, an `Int`, a `Short`, a `String` or a `UUID`. `@Index` makes queries for equal values fast, and `@FullText`
finds words.

If a property is added, goes away or gets another name (`@OldName("name") val title: String`), open the database with a higher `version`. Other
properties keep their values.

## How to build it

It is not published yet. The build needs [Rust](https://rustup.rs) and Java 17 or later:

```
cd kotlin
./gradlew test                                  # builds the library for this computer too
ANDROID_NDK_HOME=… ./build-android.sh           # the libraries for Android, in build/jniLibs
```

An Android project can include this build in its `settings.gradle.kts` with `includeBuild("…/nmdb/kotlin")`, depend on `dev.nmdb:nmdb`, use
`dev.nmdb:nmdb-ksp` with `ksp(…)`, and copy `build/jniLibs` to `src/main/jniLibs`. On a computer, the property `nmdb.library` of Java is the path of
the library.
