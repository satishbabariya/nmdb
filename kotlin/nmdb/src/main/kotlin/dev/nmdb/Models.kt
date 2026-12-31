package dev.nmdb

import kotlin.reflect.KClass

/** A link to an object of a model. It has the primary key of the object, so a program can keep it, compare it, and send it elsewhere. */
public class Link<T : Any> internal constructor(
    /** The primary key of the object. */
    public val key: Any,
) {
    override fun equals(other: Any?): Boolean = other is Link<*> && key == other.key

    override fun hashCode(): Int = key.hashCode()

    override fun toString(): String = "Link($key)"
}

/** A property of a class. It is for the code that KSP makes. */
public class Property(
    internal val name: String,
    internal val codec: Codec<*>,
    internal val oldName: String = "",
    isKey: Boolean = false,
    isIndexed: Boolean = false,
    isFullText: Boolean = false,
) {
    internal val flags =
        (if (codec.isOptional) 1 else 0) or (if (isIndexed) 2 else 0) or (if (isFullText) 4 else 0) or (if (isKey) 8 else 0)
}

/** What the database knows of a data class. */
public abstract class Structure<T : Any> internal constructor(internal val type: KClass<T>, internal val name: String) {
    public abstract val properties: List<Property>
    public abstract fun write(output: Output, value: T)
    public abstract fun read(input: Input): T
}

/** What the database knows of a class with [Part]. `F` has the columns for conditions. */
public abstract class PartType<T : Any, F : Any>(type: KClass<T>, name: String) : Structure<T>(type, name) {
    public abstract fun columns(place: Place): F
}

/**
 * What the database knows of a class with [Model], and the start of each query: `NoteModel.filter { pinned }`. `F` has the columns for
 * conditions.
 */
public abstract class ModelType<T : Any, F : Any>(type: KClass<T>, name: String) : Structure<T>(type, name) {
    public abstract fun columns(place: Place): F

    /** The primary key of an object. */
    public abstract fun keyOf(value: T): Any

    internal abstract val keyCodec: Codec<out Any>
    internal abstract val keyName: String

    internal fun writeKey(output: Output, key: Any) {
        @Suppress("UNCHECKED_CAST")
        (keyCodec as Codec<Any>).write(output, key)
    }

    internal fun readKey(input: Input): Any = keyCodec.read(input)

    /** All objects. */
    public val all: Query<T, F> get() = Query(this)

    /** The objects with a condition. */
    public fun filter(condition: F.() -> Condition): Query<T, F> = all.filter(condition)

    /** All objects, in an order. */
    public fun sorted(order: F.() -> Order): Query<T, F> = all.sorted(order)

    /** A link to the object. */
    public fun linkTo(value: T): Link<T> = Link(keyOf(value))
}

/** A [ModelType] whose key has the type `K`. */
public abstract class KeyedType<T : Any, K : Any, F : Any>(
    type: KClass<T>,
    name: String,
    override val keyName: String,
    override val keyCodec: Codec<K>,
) : ModelType<T, F>(type, name) {
    abstract override fun keyOf(value: T): K

    /** A link to the object with this key. */
    public fun link(key: K): Link<T> = Link(key)
}
