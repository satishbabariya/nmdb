package dev.nmdb

import java.nio.file.Files
import java.util.Locale

/** The functions of `crates/nmdb-jni`. Each returns an answer and a 0, or an error and a 1. */
internal object Native {
    init {
        load()
    }

    @JvmStatic external fun open(settings: ByteArray): ByteArray
    @JvmStatic external fun close(database: Long)
    @JvmStatic external fun read(database: Long, request: ByteArray): ByteArray
    @JvmStatic external fun write(database: Long, nothing: ByteArray, body: Body): ByteArray
    @JvmStatic external fun writerRead(writer: Long, request: ByteArray): ByteArray
    @JvmStatic external fun writerApply(writer: Long, command: ByteArray): ByteArray
    @JvmStatic external fun watch(database: Long, request: ByteArray, receiver: Receiver): ByteArray
    @JvmStatic external fun forget(database: Long, watch: Long)

    /** The body of a write. It must not throw. True saves the transaction. */
    fun interface Body {
        fun run(writer: Long): Boolean
    }

    /** Gets the answers to a watched request, in a thread of the library. It must not throw. */
    fun interface Receiver {
        fun deliver(answer: ByteArray)
    }

    /**
     * An Android app has the library in its package. Elsewhere it is the file in the property `nmdb.library`, or one in a jar, or one in
     * `java.library.path`.
     */
    private fun load() {
        System.getProperty("nmdb.library")?.let { return System.load(it) }
        val system = System.getProperty("os.name").lowercase(Locale.ROOT)
        val name = when {
            system.startsWith("mac") -> "macos"
            system.startsWith("windows") -> "windows"
            else -> "linux"
        }
        val processor = when (val processor = System.getProperty("os.arch")) {
            "aarch64" -> "arm64"
            "amd64", "x86_64" -> "x64"
            else -> processor
        }
        val file = System.mapLibraryName("nmdb_jni")
        val packed = Native::class.java.getResourceAsStream("/dev/nmdb/native/$name-$processor/$file")
            ?: return System.loadLibrary("nmdb_jni")
        val directory = Files.createTempDirectory("nmdb").toFile()
        val copy = directory.resolve(file)
        packed.use { source -> copy.outputStream().use { source.copyTo(it) } }
        System.load(copy.path)
        // Windows cannot delete a library in use. The next two lines do nothing there, and the system cleans the directory.
        copy.delete()
        directory.delete()
    }
}
