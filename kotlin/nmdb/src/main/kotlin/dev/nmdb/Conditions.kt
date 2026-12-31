package dev.nmdb

/** A mark in the text of a query for the next argument. The final text has its number there. */
private const val ARGUMENT = '\u0001'

/** The fields of an object in a condition are not to be mixed with those of another one. */
@DslMarker
public annotation class ColumnsDsl

/** A part of a query with its arguments. */
internal class Fragment(val text: String, val arguments: List<ByteArray> = emptyList()) {
    operator fun plus(more: String) = Fragment(text + more, arguments)

    operator fun plus(more: Fragment) = Fragment(text + more.text, arguments + more.arguments)

    override fun equals(other: Any?) = other is Fragment && text == other.text && arguments.size == other.arguments.size &&
        arguments.zip(other.arguments).all { (a, b) -> a.contentEquals(b) }

    override fun hashCode() = arguments.fold(text.hashCode()) { hash, argument -> hash * 31 + argument.contentHashCode() }

    fun write(output: Output) {
        var next = 0
        output.text(buildString { for (c in text) if (c == ARGUMENT) append('$').append(next++) else append(c) })
        if (arguments.size > 0xffff) throw DatabaseException(DatabaseException.Kind.TOO_LARGE, "A query has more than 65535 values")
        output.u16(arguments.size)
        for (argument in arguments) output.raw(argument)
    }
}

private fun <V> argument(codec: Codec<V>, value: V) = Fragment("$ARGUMENT", listOf(Output().also { codec.write(it, value) }.toByteArray()))

private val NULL = Fragment("$ARGUMENT", listOf(byteArrayOf(0)))

/** Where the object is whose columns these are. It is for the code that KSP makes. */
public class Place internal constructor(
    internal val prefix: Fragment,
    /** The object that the prefix starts at: 0 for that of the query, and more for one in [LinksColumn.any]. */
    internal val root: Int,
) {
    internal fun property(name: String) = prefix + "`$name`"

    internal companion object {
        val START = Place(Fragment(""), 0)
    }
}

/** Which objects a query finds. `and`, `or` and `!` make new ones. */
public open class Condition internal constructor(
    internal val fragment: Fragment,
    /** The objects that the condition is about. See [Place.root]. */
    internal val roots: Set<Int>,
) {
    public infix fun and(other: Condition): Condition = join(" AND ", other)

    public infix fun or(other: Condition): Condition = join(" OR ", other)

    public operator fun not(): Condition = Condition(Fragment("NOT (") + fragment + ")", roots)

    private fun join(word: String, other: Condition) =
        Condition(Fragment("(") + fragment + word + other.fragment + ")", roots + other.roots)
}

/** The objects have one of the conditions. */
public fun anyOf(conditions: Iterable<Condition>): Condition =
    conditions.reduceOrNull(Condition::or) ?: Condition(Fragment("FALSEPREDICATE"), emptySet())

/** In which order a query returns objects. */
public class Order internal constructor(internal val fragment: Fragment) {
    /** The order of those that are the same in this one. */
    public infix fun then(next: Order): Order = Order(fragment + ", " + next.fragment)
}

/** A property in a condition. */
@ColumnsDsl
public open class Column<V> internal constructor(
    internal val path: Fragment,
    internal val root: Int,
    internal val codec: Codec<V>,
    /** The path ends with a key of a map, so there can be no value at all. */
    private val isElement: Boolean = false,
) {
    public constructor(place: Place, name: String, codec: Codec<V>) : this(place.property(name), place.root, codec)

    internal fun compare(operator: String, value: Fragment) = Condition(path + " $operator " + value, setOf(root))

    internal fun compare(operator: String, value: V) = compare(operator, argument(codec, value))

    public infix fun eq(value: V): Condition = when {
        value != null -> compare("==", value)
        isElement -> !isNotNull()
        else -> compare("==", NULL)
    }

    public infix fun notEq(value: V): Condition = when {
        value == null -> isNotNull()
        isElement -> !compare("==", value)
        else -> compare("!=", value)
    }

    private fun isNotNull() = compare("!=", NULL)

    /** The value is one of these. */
    public infix fun oneOf(values: Iterable<V>): Condition = anyOf(values.map { eq(it) })
}

/** A property with an order: a number or a time. */
public open class OrderedColumn<V> internal constructor(path: Fragment, root: Int, codec: Codec<V>, isElement: Boolean = false) :
    Column<V>(path, root, codec, isElement) {
    public constructor(place: Place, name: String, codec: Codec<V>) : this(place.property(name), place.root, codec)

    public infix fun less(value: V & Any): Condition = compare("<", value)

    public infix fun lessEq(value: V & Any): Condition = compare("<=", value)

    public infix fun greater(value: V & Any): Condition = compare(">", value)

    public infix fun greaterEq(value: V & Any): Condition = compare(">=", value)
}

/** The smallest values first. */
public val Column<*>.ascending: Order get() = Order(path + " ASC")

/** The largest values first. */
public val Column<*>.descending: Order get() = Order(path + " DESC")

/** A number. `S` is the type of a sum. */
public class NumberColumn<V, S : Any> internal constructor(path: Fragment, root: Int, codec: Codec<V>, internal val sum: Codec<S>, isElement: Boolean) :
    OrderedColumn<V>(path, root, codec, isElement) {
    public constructor(place: Place, name: String, codec: Codec<V>, sum: Codec<S>) :
        this(place.property(name), place.root, codec, sum, false)
}

/** A property that is a condition itself: `filter { pinned }`. */
@ColumnsDsl
public class FlagColumn(place: Place, name: String, codec: Codec<Boolean>) :
    Condition(place.property(name) + " == " + argument(codec, true), setOf(place.root)) {
    private val column = Column(place, name, codec)

    public infix fun eq(value: Boolean): Condition = column eq value

    /** `false` first. */
    public val ascending: Order get() = column.ascending

    /** `true` first. */
    public val descending: Order get() = column.descending
}

public open class TextColumn<V> internal constructor(path: Fragment, root: Int, codec: Codec<V>, isElement: Boolean = false) :
    Column<V>(path, root, codec, isElement) {
    public constructor(place: Place, name: String, codec: Codec<V>) : this(place.property(name), place.root, codec)

    private fun matches(operator: String, text: String) = compare(operator, argument(Codecs.string, text))

    public infix fun contains(text: String): Condition = matches("CONTAINS", text)

    public infix fun startsWith(text: String): Condition = matches("BEGINSWITH", text)

    public infix fun endsWith(text: String): Condition = matches("ENDSWITH", text)

    /** `?` in the pattern is any character, and `*` any text. */
    public infix fun like(pattern: String): Condition = matches("LIKE", pattern)

    /**
     * The text has all of these words. `word*` is the start of one, and `-word` must not be there. The property must have [FullText].
     */
    public infix fun hasWords(words: String): Condition = matches("TEXT", words)

    /** The same functions, for which capital letters are as small ones. */
    public val ignoringCase: IgnoringCase get() = IgnoringCase()

    @ColumnsDsl
    public inner class IgnoringCase internal constructor() {
        public infix fun eq(text: String): Condition = this@TextColumn.matches("==[c]", text)

        public infix fun contains(text: String): Condition = this@TextColumn.matches("CONTAINS[c]", text)

        public infix fun startsWith(text: String): Condition = this@TextColumn.matches("BEGINSWITH[c]", text)

        public infix fun endsWith(text: String): Condition = this@TextColumn.matches("ENDSWITH[c]", text)

        public infix fun like(pattern: String): Condition = this@TextColumn.matches("LIKE[c]", pattern)
    }
}

/** A link to an object. */
@ColumnsDsl
public class LinkColumn<T : Any, F : Any>(place: Place, name: String, private val model: ModelType<T, F>) {
    private val path = place.property(name)
    private val root = place.root

    /** The columns of the object that the link is to. A condition for them is false if there is no link. */
    public val linked: F get() = model.columns(Place(path + ".", root))

    public infix fun eq(link: Link<T>?): Condition {
        if (link == null) {
            return Condition(path + " == " + NULL, setOf(root))
        }
        val key = Fragment("$ARGUMENT", listOf(Output().also { model.writeKey(it, link.key) }.toByteArray()))
        return Condition(path + ".`${model.keyName}` == " + key, setOf(root))
    }

    public infix fun notEq(link: Link<T>?): Condition = !eq(link)
}

/** A part of the object. */
@ColumnsDsl
public class PartColumn<T : Any, F : Any>(place: Place, name: String, private val type: PartType<T, F>) {
    private val path = place.property(name)
    private val root = place.root

    /** The columns of the part. */
    public val part: F get() = type.columns(Place(path + ".", root))

    public val isMissing: Condition get() = Condition(path + " == " + NULL, setOf(root))
}

private fun count(path: Fragment, root: Int) = NumberColumn(path + ".@count", root, Codecs.long, Codecs.long, false)

/** One of the objects at `path` has a condition. */
private fun <F : Any> any(path: Fragment, root: Int, columns: (Place) -> F, condition: F.() -> Condition): Condition {
    val variable = root + 1
    val inner = columns(Place(Fragment("\$x$variable."), variable)).condition()
    require(inner.roots.all { it == variable }) { "A condition in any { } can only have columns of the object that it is about" }
    return Condition(Fragment("SUBQUERY(") + path + ", \$x$variable, " + inner.fragment + ").@count > 0", setOf(root))
}

/** A list or a set of values. */
@ColumnsDsl
public class ValuesColumn<V>(place: Place, name: String, private val codec: Codec<V>) {
    private val path = place.property(name)
    private val root = place.root

    /** The number of elements. */
    public val count: NumberColumn<Long, Long> get() = count(path, root)

    public infix fun contains(value: V): Condition =
        Condition(Fragment("ANY ") + path + " == " + argument(codec, value), setOf(root))
}

/** A list or a set of links. */
@ColumnsDsl
public class LinksColumn<T : Any, F : Any>(place: Place, name: String, private val model: ModelType<T, F>) {
    private val path = place.property(name)
    private val root = place.root

    public val count: NumberColumn<Long, Long> get() = count(path, root)

    /** One of the objects has the condition. */
    public fun any(condition: F.() -> Condition): Condition = any(path, root, model::columns, condition)

    public infix fun contains(link: Link<T>): Condition {
        val key = Fragment("$ARGUMENT", listOf(Output().also { model.writeKey(it, link.key) }.toByteArray()))
        return Condition(Fragment("ANY ") + path + ".`${model.keyName}` == " + key, setOf(root))
    }
}

/** A list of parts. */
@ColumnsDsl
public class PartsColumn<T : Any, F : Any>(place: Place, name: String, private val type: PartType<T, F>) {
    private val path = place.property(name)
    private val root = place.root

    public val count: NumberColumn<Long, Long> get() = count(path, root)

    /** One of the parts has the condition. */
    public fun any(condition: F.() -> Condition): Condition = any(path, root, type::columns, condition)
}

/** A map. `C` is the column for one of its values. */
@ColumnsDsl
public class MapColumn<C : Any> private constructor(private val path: Fragment, private val root: Int, private val element: (Fragment, Int) -> C) {
    public val count: NumberColumn<Long, Long> get() = count(path, root)

    public infix fun containsKey(key: String): Condition =
        Condition(Fragment("ANY ") + path + ".@keys == " + argument(Codecs.string, key), setOf(root))

    /** The value for a key. It is null if there is none. */
    public operator fun get(key: String): C = element(path + "[" + argument(Codecs.string, key) + "]", root)

    /** It is for the code that KSP makes. */
    public companion object {
        public fun <V> values(place: Place, name: String, codec: Codec<V?>): MapColumn<Column<V?>> =
            MapColumn(place.property(name), place.root) { path, root -> Column(path, root, codec, true) }

        public fun <V> ordered(place: Place, name: String, codec: Codec<V?>): MapColumn<OrderedColumn<V?>> =
            MapColumn(place.property(name), place.root) { path, root -> OrderedColumn(path, root, codec, true) }

        public fun texts(place: Place, name: String, codec: Codec<String?>): MapColumn<TextColumn<String?>> =
            MapColumn(place.property(name), place.root) { path, root -> TextColumn(path, root, codec, true) }

        /** The values are links or parts, which have no conditions. */
        public fun keys(place: Place, name: String): MapColumn<Unit> = MapColumn(place.property(name), place.root) { _, _ -> }
    }
}
