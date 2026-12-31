// The examples of `kotlin/README.md`, except for the screen, which needs Android.

package dev.nmdb.tests.guide

import dev.nmdb.Database
import dev.nmdb.Index
import dev.nmdb.Key
import dev.nmdb.Link
import dev.nmdb.Model
import dev.nmdb.descending
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Rule
import org.junit.rules.TemporaryFolder
import java.time.Duration
import java.time.Instant
import java.util.UUID
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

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

class GuideTest {
    @get:Rule
    val directory = TemporaryFolder()

    @Test
    fun theExamplesWork(): Unit = runBlocking {
        val database = Database.open(directory.root.resolve("notes.nmdb"), NoteModel)
        val lastYear = Instant.now() - Duration.ofDays(365)
        val old = Note(title = "Old", created = Instant.EPOCH)
        database.write { put(old) }

        val work = Folder(name = "Work")
        database.write {
            put(work)
            put(Note(title = "Milk", folder = FolderModel.linkTo(work)))
            delete(NoteModel.filter { created less lastYear })
        }

        assertNull(database.find(NoteModel, old.id))
        val query = NoteModel.filter { !(tags contains "done") }.sorted { created.descending }
        val milk = database.live(query).first().single()
        database.write { update(NoteModel, milk.id) { copy(pinned = !pinned) } }
        val pinned = database.fetch(NoteModel.filter { pinned and (folder.linked.name eq "Work") }.limit(10))
        assertEquals(listOf("Milk"), pinned.map { it.title })
        assertEquals(1, database.count(NoteModel.all))
        database.close()
    }
}
