package dev.nmdb

import java.nio.ByteBuffer
import java.nio.ByteOrder

// The bytes that `nmdb-bridge` reads and writes. Its file `wire.rs` describes them.

internal object Tag {
    const val NULL = 0
    const val INT = 1
    const val BOOL = 2
    const val FLOAT = 3
    const val DOUBLE = 4
    const val STRING = 5
    const val BINARY = 6
    const val TIMESTAMP = 7
    const val UUID = 9
    const val DECIMAL = 10
    const val LIST = 11
    const val MAP = 12
    const val PART = 13
}

/** A message to the library. */
public class Output internal constructor() {
    private var buffer = allocate(256)

    private fun allocate(size: Int) = ByteBuffer.allocate(size).order(ByteOrder.LITTLE_ENDIAN)

    private fun room(size: Int): ByteBuffer {
        if (buffer.remaining() < size) {
            val larger = allocate(maxOf(Math.addExact(buffer.position(), size), minOf(buffer.capacity(), Int.MAX_VALUE / 2) * 2))
            buffer.flip()
            buffer = larger.put(buffer)
        }
        return buffer
    }

    internal fun u8(value: Int) {
        room(1).put(value.toByte())
    }

    internal fun u16(value: Int) {
        room(2).putShort(value.toShort())
    }

    internal fun i32(value: Int) {
        room(4).putInt(value)
    }

    internal fun i64(value: Long) {
        room(8).putLong(value)
    }

    internal fun raw(bytes: ByteArray) {
        room(bytes.size).put(bytes)
    }

    internal fun bytes(bytes: ByteArray) {
        i32(bytes.size)
        raw(bytes)
    }

    internal fun text(text: String) {
        bytes(text.toByteArray())
    }

    internal fun toByteArray(): ByteArray = buffer.array().copyOf(buffer.position())
}

/** An answer of the library. */
public class Input internal constructor(bytes: ByteArray, end: Int) {
    private val buffer = ByteBuffer.wrap(bytes, 0, end).order(ByteOrder.LITTLE_ENDIAN)

    internal fun u8(): Int = buffer.get().toInt()

    internal fun i32(): Int = buffer.getInt()

    internal fun i64(): Long = buffer.getLong()

    internal fun f32(): Float = buffer.getFloat()

    internal fun f64(): Double = buffer.getDouble()

    internal fun bytes(): ByteArray = ByteArray(i32()).also { buffer.get(it) }

    internal fun text(): String {
        val len = i32()
        val text = String(buffer.array(), buffer.position(), len, Charsets.UTF_8)
        buffer.position(buffer.position() + len)
        return text
    }

    /** Takes the tag of a value. False if it is null. */
    internal fun has(tag: Int): Boolean {
        val found = u8()
        check(found == tag || found == Tag.NULL) { "The library returned a value of the type $found, not $tag" }
        return found == tag
    }

    internal fun expect(tag: Int) {
        if (!has(tag)) {
            throw DatabaseException(DatabaseException.Kind.TYPE_MISMATCH, "A property has no value, but its type in Kotlin needs one")
        }
    }

    /** The next value is null. If not, nothing is taken. */
    internal fun isNull(): Boolean = buffer.get(buffer.position()).toInt() == Tag.NULL
}

/** The answer, or the error as an exception. */
internal fun ByteArray.answer(): Input {
    if (last().toInt() != 0) {
        throw DatabaseException.of(this, size - 1)
    }
    return Input(this, size - 1)
}
