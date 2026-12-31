package dev.nmdb.tests

import dev.nmdb.Database
import dev.nmdb.DatabaseException
import dev.nmdb.DatabaseException.Kind
import dev.nmdb.Transaction
import dev.nmdb.anyOf
import dev.nmdb.ascending
import dev.nmdb.descending
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.produceIn
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Rule
import org.junit.rules.TemporaryFolder
import java.math.BigDecimal
import java.time.Instant
import java.util.UUID
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

class DatabaseTest {
    @get:Rule
    val directory = TemporaryFolder()

    private fun open() = Database.open(directory.root.resolve("notes.nmdb"), NoteModel)

    private fun failure(body: () -> Unit) = assertFailsWith<DatabaseException> { body() }.kind

    @Test
    fun objectsComeBackAsTheyWere() {
        val work = Folder(7, "Work")
        val note = Note(
            id = 1,
            title = "Milk \u0000 🥛",
            pinned = true,
            created = Instant.parse("1969-12-31T23:59:58.250Z"),
            size = -5,
            folder = FolderModel.linkTo(work),
            folders = listOf(FolderModel.link(8), FolderModel.link(7)),
            tags = setOf("b", "a"),
            counts = mapOf("x" to 1, "y" to 2),
            place = Place("Home", 1.5, listOf(Corner(1), Corner(2))),
            places = listOf(Place("A"), Place("B")),
            `in` = Color.BLUE,
        )
        open().use { database ->
            database.writeBlocking {
                put(work)
                put(Folder(8, "Home", FolderModel.link(7)))
                assertTrue(put(note))
                assertFalse(put(note))
            }
            assertEquals(note, database.find(NoteModel, 1))
            assertEquals(work, database.find(FolderModel, note.folder))
            assertNull(database.find(NoteModel, 2))
            val changed = database.writeBlocking {
                update(NoteModel, 1) { copy(title = "Bread", place = null, places = places.reversed(), counts = counts - "x", size = null) }
            }
            assertEquals("Bread", changed!!.title)
            assertEquals(changed, database.find(NoteModel, 1))
        }
        open().use { assertEquals("Bread", it.fetch(NoteModel.all).single().title) }
    }

    @Test
    fun allTypes() {
        val key = UUID.fromString("00112233-4455-6677-8899-aabbccddeeff")
        val everything = Everything(
            key, -3, 0.1f, -2.5, BigDecimal("12.50"), listOf(Byte8(1.0)), null, true, listOf(Instant.MIN.plusSeconds(1), null, Instant.EPOCH),
            mapOf("a" to null, "b" to "c"), mapOf("f" to FolderModel.link(1)), mapOf("c" to Corner(4)), setOf(key, UUID(0, 1)),
        )
        Database.open(directory.root.resolve("all.nmdb"), EverythingModel, OuterInnerModel).use { database ->
            database.writeBlocking {
                put(Folder(1, "One"))
                put(everything)
                put(Outer.Inner(1, byteArrayOf(1, 0, -1)))
            }
            assertEquals(everything, database.find(EverythingModel, key))
            assertEquals(1, database.count(EverythingModel.filter { decimal greater BigDecimal(12) and (texts["b"] eq "c") }))
            assertEquals(BigDecimal("12.50"), database.sum(EverythingModel.all) { decimal })
            assertEquals(12.5, database.average(EverythingModel.all) { decimal })
            assertContentEquals(byteArrayOf(1, 0, -1), database.find(OuterInnerModel, 1)!!.data)
            // A map keeps no link to an object that is gone.
            database.writeBlocking { delete(FolderModel, 1) }
            assertEquals(emptyMap(), database.find(EverythingModel, key)!!.links)
        }
    }

    @Test
    fun conditions(): Unit = open().use { database ->
        database.writeBlocking {
            put(Folder(1, "Work"))
            put(Folder(2, "Home", FolderModel.link(1)))
            put(Note(1, "Milk", "buy fresh milk", pinned = true, size = 3, folder = FolderModel.link(1), tags = setOf("a")))
            put(Note(2, "Bread", "bake it", size = 5, folder = FolderModel.link(2), counts = mapOf("x" to 9), any = "word"))
            put(Note(3, "milky way", "stars", places = listOf(Place("Sky", 9.0)), folders = listOf(FolderModel.link(2))))
            put(Note(4, "", "", place = Place("Sea", -2.0), created = Instant.ofEpochSecond(5), `in` = Color.BLUE))
        }
        fun ids(condition: NoteModel.Columns.() -> dev.nmdb.Condition) =
            database.fetch(NoteModel.filter(condition).sorted { id.ascending }).map { it.id.toInt() }

        assertEquals(listOf(1), ids { pinned })
        assertEquals(listOf(2, 3, 4), ids { !pinned })
        assertEquals(listOf(1), ids { title contains "ilk" and pinned })
        assertEquals(listOf(1, 3), ids { title.ignoringCase startsWith "MILK" })
        assertEquals(listOf(3, 4), ids { size eq null })
        assertEquals(listOf(1, 2), ids { size notEq null })
        assertEquals(listOf(2), ids { size greater 3 })
        assertEquals(listOf(1, 4), ids { id oneOf listOf(1, 4, 9) })
        assertEquals(emptyList(), ids { anyOf(emptyList()) })
        assertEquals(listOf(1), ids { folder.linked.name eq "Work" })
        assertEquals(listOf(2), ids { folder.linked.parent.linked.name eq "Work" })
        assertEquals(listOf(2), ids { folder eq FolderModel.link(2) })
        assertEquals(listOf(3, 4), ids { folder eq null })
        assertEquals(listOf(3), ids { folders.any { name eq "Home" and (parent.linked.name eq "Work") } })
        assertEquals(listOf(3), ids { folders contains FolderModel.link(2) })
        assertEquals(listOf(1), ids { tags contains "a" })
        assertEquals(listOf(2, 3, 4), ids { tags.count eq 0 })
        assertEquals(listOf(2), ids { counts["x"] greater 8 })
        assertEquals(listOf(1, 3, 4), ids { counts["x"] eq null })
        assertEquals(listOf(1, 3, 4), ids { counts["x"] notEq 9 })
        assertEquals(listOf(1, 2, 3, 4), ids { counts["x"] oneOf listOf(null, 9) })
        assertEquals(Kind.TOO_LARGE, failure { ids { size oneOf (0..65535).toList() } })
        assertEquals(listOf(2), ids { counts containsKey "x" })
        assertEquals(listOf(4), ids { place.part.height less 0.0 })
        assertEquals(listOf(1, 2, 3), ids { place.isMissing })
        assertEquals(listOf(3), ids { places.any { height greaterEq 9.0 } })
        assertEquals(listOf(2), ids { any eq "word" })
        assertEquals(listOf(4), ids { `in` eq Color.BLUE })
        assertEquals(listOf(4), ids { created greater Instant.EPOCH })
        assertEquals(listOf(1), ids { body hasWords "milk fre*" })
        // Without `note`, that is an error of the compiler.
        assertFailsWith<IllegalArgumentException> { ids { val note = this; folders.any { note.pinned } } }

        val sorted = NoteModel.sorted { pinned.descending then title.descending }
        assertEquals(listOf(1L, 3, 2, 4), database.fetch(sorted).map { it.id })
        assertEquals(listOf(3L, 2), database.fetch(sorted.skip(1).limit(2)).map { it.id })
        assertEquals(1, database.first(sorted)!!.id)
        assertNull(database.first(sorted.limit(0)))
        assertEquals(8L, database.sum(NoteModel.all) { size })
        assertEquals(4.0, database.average(NoteModel.all) { size })
        assertEquals(5, database.max(NoteModel.all) { size })
        assertNull(database.min(NoteModel.filter { pinned and !pinned }) { size })

        assertEquals(NoteModel.filter { title eq "a" }, NoteModel.filter { title eq "a" })
        assertNotEquals(NoteModel.filter { title eq "a" }, NoteModel.filter { title eq "b" })
    }

    @Test
    fun aWriteThatFailsChangesNothing(): Unit = open().use { database ->
        database.writeBlocking { put(Note(1)) }
        assertFailsWith<IllegalStateException> {
            database.writeBlocking {
                delete(NoteModel.all)
                assertEquals(0, count(NoteModel.all))
                assertEquals(1, database.count(NoteModel.all))
                error("no")
            }
        }
        assertEquals(Kind.DUPLICATE_KEY, failure { database.writeBlocking { insert(Note(1)) } })
        assertEquals(Kind.NOT_FOUND, failure { database.writeBlocking { update(Note(2)) } })
        assertEquals(Kind.NOT_FOUND, failure { database.writeBlocking { put(Note(1, folder = FolderModel.link(9))) } })
        assertEquals(Kind.NOT_ALLOWED, failure { database.writeBlocking { database.writeBlocking { } } })
        assertEquals(listOf(Note(1)), database.fetch(NoteModel.all))
        assertNull(database.writeBlocking { update(NoteModel, 5) { copy(title = "x") } })
        assertTrue(database.writeBlocking { delete(Note(1)) })
        assertFalse(database.writeBlocking { delete(NoteModel, 1) })

        var kept: Transaction? = null
        database.writeBlocking { kept = this }
        assertFailsWith<IllegalStateException> { kept!!.count(NoteModel.all) }
    }

    @Test
    fun aClosedDatabaseIsAnError() {
        val database = open()
        database.close()
        database.close()
        assertEquals(Kind.NOT_ALLOWED, failure { database.count(NoteModel.all) })
        assertEquals(Kind.NOT_ALLOWED, failure { runBlocking { database.live(NoteModel.all).first() } })
        directory.root.resolve("text").writeText("this is no database, only a text that is a bit longer")
        assertEquals(Kind.INVALID_FILE, failure { Database.open(directory.root.resolve("text"), NoteModel) })
    }

    @Test
    fun flowsFollowTheChanges(): Unit = runBlocking {
        open().use { database ->
            withTimeout(60_000) {
                suspend fun <T> ReceiveChannel<T>.until(expected: T) {
                    while (receive() != expected) continue
                }
                val pinned = database.live(NoteModel.filter { pinned }.sorted { id.ascending }).produceIn(this)
                val count = database.liveCount(NoteModel.all).produceIn(this)
                val one = database.liveFind(NoteModel, 2).produceIn(this)
                pinned.until(emptyList())
                count.until(0)
                one.until(null)

                database.write { put(Note(1, pinned = true)) }
                pinned.until(listOf(Note(1, pinned = true)))
                // Another program does the same as this one.
                open().use { other -> other.write { put(Note(2, pinned = true)) } }
                pinned.until(listOf(Note(1, pinned = true), Note(2, pinned = true)))
                one.until(Note(2, pinned = true))
                count.until(2)
                listOf(pinned, count, one).forEach { it.cancel() }

                // A flow ends with its error.
                val wrong = database.live(NoteModel.filter { title hasWords "milk" })
                assertFailsWith<DatabaseException> { wrong.first() }
                val open = async { runCatching { database.live(NoteModel.all).collect {} } }
                database.live(NoteModel.all).first()
                database.close()
                assertEquals(Kind.NOT_ALLOWED, (open.await().exceptionOrNull() as DatabaseException).kind)
            }
        }
    }

    @Test
    fun namesCanBeWordsOfKotlin() {
        val file = directory.root.resolve("odd.nmdb")
        Database.open(file, dev.nmdb.tests.`when`.OddModel).use { database ->
            val odd = dev.nmdb.tests.`when`.Odd(1, "x", mapOf("a" to dev.nmdb.tests.`when`.Odd.State.ON))
            database.writeBlocking { put(odd) }
            assertEquals(odd, database.find(dev.nmdb.tests.`when`.OddModel, 1))
        }
    }

    @Test
    fun manyThreadsUseOneDatabase(): Unit = runBlocking {
        open().use { database ->
            (0 until 50).map { id ->
                async(Dispatchers.Default) {
                    database.write { insert(Note(id.toLong())) }
                    assertEquals(Note(id.toLong()), database.find(NoteModel, id.toLong()))
                }
            }.awaitAll()
            assertEquals(50, database.count(NoteModel.all))
        }
    }

    @Test
    fun aPropertyGetsANewNameAndTheFileIsEncrypted() {
        val file = directory.root.resolve("people.nmdb")
        val key = ByteArray(64) { it.toByte() }
        Database.open(file, PersonBeforeModel, encryptionKey = key).use { it.writeBlocking { put(PersonBefore("a", "Ada")) } }
        assertEquals(Kind.SCHEMA, failure { Database.open(file, PersonAfterModel, encryptionKey = key) })
        Database.open(file, PersonAfterModel, version = 1, encryptionKey = key).use {
            assertEquals(listOf(PersonAfter("a", "Ada", 0)), it.fetch(PersonAfterModel.all))
        }
        assertTrue(failure { Database.open(file, PersonAfterModel, version = 1) } in listOf(Kind.INVALID_FILE, Kind.WRONG_KEY))
    }
}
