package dev.nmdb.tests

import dev.nmdb.FullText
import dev.nmdb.Index
import dev.nmdb.Key
import dev.nmdb.Link
import dev.nmdb.Model
import dev.nmdb.OldName
import dev.nmdb.Part
import java.math.BigDecimal
import java.time.Instant
import java.util.UUID

@Model
data class Folder(@Key val id: Long, val name: String, val parent: Link<Folder>? = null)

enum class Color { RED, BLUE }

@Part
data class Place(val name: String, val height: Double? = null, val corners: List<Corner> = emptyList())

@Part
data class Corner(val x: Int)

@Model
data class Note(
    @Key val id: Long,
    @Index val title: String = "",
    @FullText val body: String = "",
    val pinned: Boolean = false,
    val created: Instant = Instant.EPOCH,
    val size: Int? = null,
    val folder: Link<Folder>? = null,
    val folders: List<Link<Folder>> = emptyList(),
    val tags: Set<String> = emptySet(),
    val counts: Map<String, Long> = emptyMap(),
    val place: Place? = null,
    val places: List<Place> = emptyList(),
    // A word of the language of queries
    val any: String = "",
    val `in`: Color = Color.RED,
)

/** All other types */
@Model(name = "All")
data class Everything(
    @Key val key: UUID,
    val short: Short,
    val float: Float,
    val double: Double,
    val decimal: BigDecimal,
    val bytes: List<Byte8>,
    val color: Color?,
    val flag: Boolean?,
    val times: List<Instant?>,
    val texts: Map<String, String?>,
    val links: Map<String, Link<Folder>>,
    val parts: Map<String, Corner>,
    val ids: Set<UUID>,
)

@Part
data class Byte8(val value: Bytes)

typealias Bytes = Double

@Model(name = "Person")
internal data class PersonBefore(@Key val id: String, val name: String)

@Model(name = "Person")
internal data class PersonAfter(@Key val id: String, @OldName("name") val fullName: String, val age: Int)

class Outer {
    @Model
    data class Inner(@Key val id: Int, val data: ByteArray)
}
