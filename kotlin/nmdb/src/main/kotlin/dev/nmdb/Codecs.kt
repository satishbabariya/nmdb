package dev.nmdb

import java.math.BigDecimal
import java.time.Instant
import java.util.UUID

/** How a type of Kotlin is in the database. It is for the code that KSP makes. */
public abstract class Codec<V> internal constructor(
    internal val type: Int,
    internal val isOptional: Boolean = false,
    internal val collection: Int = 0,
    /** The model of a link or a part. */
    internal val target: Lazy<Structure<*>>? = null,
) {
    public abstract fun write(output: Output, value: V)
    public abstract fun read(input: Input): V
}

private class Simple<V>(private val tag: Int, private val put: Output.(V) -> Unit, private val take: Input.() -> V) : Codec<V>(tag) {
    override fun write(output: Output, value: V) {
        output.u8(tag)
        output.put(value)
    }

    override fun read(input: Input): V {
        input.expect(tag)
        return input.take()
    }
}

/** The types that a property can have. It is for the code that KSP makes. */
public object Codecs {
    public val long: Codec<Long> = Simple(Tag.INT, Output::i64, Input::i64)
    public val int: Codec<Int> = Simple(Tag.INT, { i64(it.toLong()) }, { Math.toIntExact(i64()) })
    public val short: Codec<Short> = Simple(Tag.INT, { i64(it.toLong()) }) {
        val value = i64()
        value.toShort().also { if (it.toLong() != value) throw ArithmeticException("$value is no Short") }
    }
    public val boolean: Codec<Boolean> = Simple(Tag.BOOL, { u8(if (it) 1 else 0) }, { u8() != 0 })
    public val float: Codec<Float> = Simple(Tag.FLOAT, { i32(it.toRawBits()) }, Input::f32)
    public val double: Codec<Double> = Simple(Tag.DOUBLE, { i64(it.toRawBits()) }, Input::f64)
    public val string: Codec<String> = Simple(Tag.STRING, Output::text, Input::text)
    public val bytes: Codec<ByteArray> = Simple(Tag.BINARY, Output::bytes, Input::bytes)
    public val decimal: Codec<BigDecimal> = Simple(Tag.DECIMAL, { text(it.toString()) }, { BigDecimal(text()) })

    // An instant before 1970 has nanoseconds that count forward, and the database has some that count back.
    public val instant: Codec<Instant> = Simple(Tag.TIMESTAMP, {
        val isBackward = it.epochSecond < 0 && it.nano > 0
        i64(if (isBackward) it.epochSecond + 1 else it.epochSecond)
        i32(if (isBackward) it.nano - 1_000_000_000 else it.nano)
    }, { Instant.ofEpochSecond(i64(), i32().toLong()) })

    // The bytes of a UUID are in the order of its text.
    public val uuid: Codec<UUID> = Simple(Tag.UUID, {
        i64(java.lang.Long.reverseBytes(it.mostSignificantBits))
        i64(java.lang.Long.reverseBytes(it.leastSignificantBits))
    }, { UUID(java.lang.Long.reverseBytes(i64()), java.lang.Long.reverseBytes(i64())) })

    /** `values` are all of the enum. */
    public fun <V : Enum<V>> enum(values: List<V>): Codec<V> = Simple(Tag.STRING, { text(it.name) }) {
        val name = text()
        values.find { it.name == name }
            ?: throw DatabaseException(DatabaseException.Kind.TYPE_MISMATCH, "The enum of the property has no $name")
    }

    public fun <T : Any> link(model: () -> ModelType<T, *>): Codec<Link<T>> {
        val target = lazy(LazyThreadSafetyMode.PUBLICATION, model)
        return object : Codec<Link<T>>(11, target = target) {
            override fun write(output: Output, value: Link<T>) = target.value.writeKey(output, value.key)

            override fun read(input: Input): Link<T> = Link(target.value.readKey(input))
        }
    }

    public fun <T : Any> part(model: () -> PartType<T, *>): Codec<T> {
        val target = lazy(LazyThreadSafetyMode.PUBLICATION, model)
        return object : Codec<T>(12, target = target) {
            override fun write(output: Output, value: T) {
                output.u8(Tag.PART)
                target.value.write(output, value)
            }

            override fun read(input: Input): T {
                input.expect(Tag.PART)
                return target.value.read(input)
            }
        }
    }

    public fun <V : Any> optional(codec: Codec<V>): Codec<V?> = object : Codec<V?>(codec.type, true, 0, codec.target) {
        override fun write(output: Output, value: V?) {
            if (value == null) output.u8(Tag.NULL) else codec.write(output, value)
        }

        override fun read(input: Input): V? {
            if (input.isNull()) {
                input.u8()
                return null
            }
            return codec.read(input)
        }
    }

    public fun <V> list(codec: Codec<V>): Codec<List<V>> = object : Codec<List<V>>(codec.type, codec.isOptional, 1, codec.target) {
        override fun write(output: Output, value: List<V>) = writeAll(output, value, codec)

        override fun read(input: Input): List<V> {
            input.expect(Tag.LIST)
            return List(input.i32()) { codec.read(input) }
        }
    }

    public fun <V> set(codec: Codec<V>): Codec<Set<V>> = object : Codec<Set<V>>(codec.type, codec.isOptional, 2, codec.target) {
        override fun write(output: Output, value: Set<V>) = writeAll(output, value, codec)

        override fun read(input: Input): Set<V> {
            input.expect(Tag.LIST)
            val count = input.i32()
            return LinkedHashSet<V>(count * 2).apply { repeat(count) { add(codec.read(input)) } }
        }
    }

    private fun <V> writeAll(output: Output, values: Collection<V>, codec: Codec<V>) {
        output.u8(Tag.LIST)
        output.i32(values.size)
        for (value in values) codec.write(output, value)
    }

    public fun <V> map(codec: Codec<V>): Codec<Map<String, V>> =
        object : Codec<Map<String, V>>(codec.type, codec.isOptional, 3, codec.target) {
            override fun write(output: Output, value: Map<String, V>) {
                output.u8(Tag.MAP)
                output.i32(value.size)
                for ((key, element) in value) {
                    output.text(key)
                    codec.write(output, element)
                }
            }

            override fun read(input: Input): Map<String, V> {
                input.expect(Tag.MAP)
                val count = input.i32()
                return LinkedHashMap<String, V>(count * 2).apply { repeat(count) { put(input.text(), codec.read(input)) } }
            }
        }
}
