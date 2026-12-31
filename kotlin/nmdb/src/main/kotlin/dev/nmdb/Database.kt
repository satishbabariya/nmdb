package dev.nmdb

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext
import java.io.File
import java.math.BigDecimal
import kotlin.reflect.KClass

/** The classes of a database, in the order of their numbers. */
internal class Classes(models: Array<out ModelType<*, *>>) {
    private val all = LinkedHashMap<Structure<*>, Int>()
    private val byType = HashMap<KClass<*>, ModelType<*, *>>()

    init {
        models.forEach(::add)
    }

    /** Adds a class, and all that it has links to or parts of. */
    private fun add(structure: Structure<*>) {
        if (all.putIfAbsent(structure, all.size) != null) return
        if (structure is ModelType<*, *>) byType[structure.type] = structure
        for (property in structure.properties) property.codec.target?.let { add(it.value) }
    }

    fun numberOf(model: Structure<*>): Int = requireNotNull(all[model]) { "The database was opened without the model ${model.name}" }

    fun <T : Any> modelOf(value: T): ModelType<T, *> {
        val model = requireNotNull(byType[value::class]) { "The database was opened without a model for ${value::class}" }
        @Suppress("UNCHECKED_CAST")
        return model as ModelType<T, *>
    }

    fun write(output: Output) {
        output.u16(all.size)
        for (structure in all.keys) {
            output.text(structure.name)
            output.u8(if (structure is PartType<*, *>) 1 else 0)
            output.u16(structure.properties.size)
            for (property in structure.properties) {
                output.text(property.name)
                output.text(property.oldName)
                output.u8(property.codec.type)
                output.u8(property.flags)
                output.u8(property.codec.collection)
                output.text(property.codec.target?.value?.name ?: "")
            }
        }
    }
}

/** What can be read from a database, and in a transaction. Objects are copies: they stay as they are when the database changes. */
public abstract class Reads internal constructor(internal val classes: Classes) {
    internal abstract fun read(request: ByteArray): ByteArray

    internal fun request(what: Int, query: Query<*, *>, column: String? = null): ByteArray {
        val output = Output()
        output.u8(what)
        column?.let(output::text)
        query.write(output, classes)
        return output.toByteArray()
    }

    internal fun findRequest(model: ModelType<*, *>, key: Any): ByteArray {
        val output = Output()
        output.u8(FIND)
        output.u16(classes.numberOf(model))
        model.writeKey(output, key)
        return output.toByteArray()
    }

    /** The objects that a query finds. */
    public fun <T : Any> fetch(query: Query<T, *>): List<T> = objects(query.model, read(request(ROWS, query)))

    /** The first object that a query finds. */
    public fun <T : Any> first(query: Query<T, *>): T? =
        fetch(if (query.limit == 0) query else query.limit(1)).firstOrNull()

    /** How many objects a query finds. */
    public fun count(query: Query<*, *>): Long = read(request(COUNT, query)).answer().i64()

    /** The object with this primary key. */
    public fun <T : Any, K : Any> find(model: KeyedType<T, K, *>, key: K): T? = objects(model, read(findRequest(model, key))).firstOrNull()

    /** The object that a link is to. */
    public fun <T : Any> find(model: ModelType<T, *>, link: Link<T>?): T? =
        link?.let { objects(model, read(findRequest(model, it.key))).firstOrNull() }

    /** The smallest value of a column in the objects that a query finds. It is null if there is none. */
    public fun <F : Any, V> min(query: Query<*, F>, column: F.() -> OrderedColumn<V>): V? = aggregate(MIN, query, column) { it.codec }

    /** The largest value of a column in the objects that a query finds. It is null if there is none. */
    public fun <F : Any, V> max(query: Query<*, F>, column: F.() -> OrderedColumn<V>): V? = aggregate(MAX, query, column) { it.codec }

    public fun <F : Any, S : Any> sum(query: Query<*, F>, column: F.() -> NumberColumn<*, S>): S =
        checkNotNull(aggregate(SUM, query, column) { it.sum })

    /** The average of the values that are not null. It is null if there is none. */
    public fun <F : Any> average(query: Query<*, F>, column: F.() -> NumberColumn<*, *>): Double? {
        val sum = query.model.columns(Place.START).column().sum
        if (sum === Codecs.decimal) return aggregate(AVERAGE, query, column) { Codecs.decimal }?.toDouble()
        return aggregate(AVERAGE, query, column) { Codecs.double }
    }

    private fun <F : Any, C : Column<*>, V> aggregate(what: Int, query: Query<*, F>, column: F.() -> C, codec: (C) -> Codec<V>): V? {
        val found = query.model.columns(Place.START).column()
        val name = found.path.text.removeSurrounding("`")
        require('`' !in name && found.path.arguments.isEmpty()) { "The column must be one of the objects themselves" }
        val answer = read(request(what, query, name)).answer()
        return if (answer.isNull()) null else codec(found).read(answer)
    }

    internal companion object {
        const val ROWS = 1
        const val COUNT = 2
        const val FIND = 3
        const val MIN = 4
        const val MAX = 5
        const val SUM = 6
        const val AVERAGE = 7

        fun <T : Any> objects(model: Structure<T>, bytes: ByteArray): List<T> {
            val answer = bytes.answer()
            return List(answer.i32()) { model.read(answer) }
        }
    }
}

/**
 * An open database. All threads can use it. A program opens a file once, and keeps it open.
 *
 * ```
 * val database = Database.open(File(context.filesDir, "notes.nmdb"), NoteModel)
 * database.write { put(Note(id = 1, title = "Milk")) }
 * val pinned = database.fetch(NoteModel.filter { pinned })
 * ```
 */
public class Database private constructor(classes: Classes, private val number: Long) : Reads(classes), AutoCloseable {
    override fun read(request: ByteArray): ByteArray = Native.read(number, request)

    /**
     * Runs [body] in a transaction, in a thread for such work. All changes are saved together, or none if [body] throws. Reads after this have
     * the changes.
     */
    public suspend fun <R> write(body: Transaction.() -> R): R = withContext(Dispatchers.IO) { writeBlocking(body) }

    /** As [write], in this thread. It waits for other writes and for the disk, so it is not for the main thread of an app. */
    public fun <R> writeBlocking(body: Transaction.() -> R): R {
        var result: Result<R>? = null
        val answer = Native.write(number, ByteArray(0)) { writer ->
            val transaction = Transaction(classes, writer)
            result = runCatching { transaction.body() }
            transaction.end()
            result!!.isSuccess
        }
        // What the body threw comes first: the answer is only that it did not finish.
        val value = result?.getOrThrow()
        answer.answer()
        @Suppress("UNCHECKED_CAST")
        return value as R
    }

    /**
     * The objects that a query finds, and again each time that they change, by this program or another one. In Compose, a screen follows them with
     *
     * ```
     * val notes by remember(query) { database.live(query) }.collectAsState(emptyList())
     * ```
     *
     * If the changes come faster than they are collected, only the newest objects count.
     */
    public fun <T : Any> live(query: Query<T, *>): Flow<List<T>> = watch(request(ROWS, query)) { objects(query.model, it) }

    /** As [count], and again each time that the number changes. */
    public fun liveCount(query: Query<*, *>): Flow<Long> = watch(request(COUNT, query)) { it.answer().i64() }

    /** As [find], and again each time that the object changes. It is null as long as there is no object. */
    public fun <T : Any, K : Any> liveFind(model: KeyedType<T, K, *>, key: K): Flow<T?> =
        watch(findRequest(model, key)) { objects(model, it).firstOrNull() }

    private fun <R> watch(request: ByteArray, read: (ByteArray) -> R): Flow<R> = callbackFlow {
        val watch = Native.watch(number, request) { trySend(it) }.answer().i64()
        awaitClose { Native.forget(number, watch) }
    }.buffer(Channel.CONFLATED).map { read(it) }.flowOn(Dispatchers.Default)

    /** Closes the file. The functions of the database throw after this, and its flows get nothing more. */
    override fun close(): Unit = Native.close(number)

    public companion object {
        /**
         * Opens a database. The file is made if there is none.
         *
         * @param models the models of the objects. Those that they have links to or parts of come with them.
         * @param version the version of the models. It must be higher than before if a property changed.
         * @param encryptionKey 64 bytes with which the file is encrypted
         * @param inMemory the data is gone when the database is closed
         */
        public fun open(
            path: File,
            vararg models: ModelType<*, *>,
            version: Long = 0,
            encryptionKey: ByteArray? = null,
            inMemory: Boolean = false,
        ): Database {
            require(encryptionKey == null || encryptionKey.size == 64) { "An encryption key has 64 bytes" }
            val classes = Classes(models)
            val settings = Output()
            settings.text(path.path)
            settings.u8(if (inMemory) 1 else 0)
            settings.u8(if (encryptionKey != null) 1 else 0)
            encryptionKey?.let(settings::raw)
            settings.i64(version)
            classes.write(settings)
            return Database(classes, Native.open(settings.toByteArray()).answer().i64())
        }
    }
}

/** A transaction of [Database.write]. It is for the thread and the time of the function that has it. */
@ColumnsDsl
public class Transaction internal constructor(classes: Classes, writer: Long) : Reads(classes) {
    private val thread = Thread.currentThread()

    /** 0 after the transaction. */
    private var writer = writer
        get() {
            check(field != 0L) { "The transaction has ended" }
            check(Thread.currentThread() === thread) { "A transaction is for one thread" }
            return field
        }

    internal fun end() {
        writer = 0
    }

    override fun read(request: ByteArray): ByteArray = Native.writerRead(writer, request)

    private fun apply(command: Output) = Native.writerApply(writer, command.toByteArray()).answer()

    private fun <T : Any> save(command: Int, value: T): Boolean {
        val model = classes.modelOf(value)
        val output = Output()
        output.u8(command)
        output.u16(classes.numberOf(model))
        model.write(output, value)
        return apply(output).u8() != 0
    }

    /** Adds an object. Fails if there is one with its key. */
    public fun insert(value: Any) {
        save(INSERT, value)
    }

    /** Saves an object, which takes the place of the one with its key if there is one. True if there was none. */
    public fun put(value: Any): Boolean = save(PUT, value)

    /** Saves an object that is there already. Fails if there is none with its key. */
    public fun update(value: Any) {
        save(UPDATE, value)
    }

    /** Puts what [change] returns in the place of the object with this key. Returns null, and does nothing, if there is none. */
    public fun <T : Any, K : Any> update(model: KeyedType<T, K, *>, key: K, change: T.() -> T): T? {
        val new = find(model, key)?.change() ?: return null
        require(model.keyOf(new) == key) { "The primary key of an object cannot change" }
        update(new)
        return new
    }

    private fun remove(model: ModelType<*, *>, key: Any): Boolean {
        val output = Output()
        output.u8(DELETE)
        output.u16(classes.numberOf(model))
        model.writeKey(output, key)
        return apply(output).u8() != 0
    }

    /** Deletes the object with the key of this one. False if there is none. */
    public fun delete(value: Any): Boolean {
        val model = classes.modelOf(value)
        return remove(model, model.keyOf(value))
    }

    /** Deletes the object with this key. False if there is none. */
    public fun <K : Any> delete(model: KeyedType<*, K, *>, key: K): Boolean = remove(model, key)

    /** Deletes all objects that a query finds, and returns how many there were. */
    public fun delete(query: Query<*, *>): Long {
        require(query.skipped == 0 && query.limit == Query.NO_LIMIT) { "A query for objects to delete cannot have a limit" }
        val output = Output()
        output.u8(DELETE_WHERE)
        query.write(output, classes)
        return apply(output).i64()
    }

    private companion object {
        const val INSERT = 1
        const val UPDATE = 2
        const val PUT = 3
        const val DELETE = 4
        const val DELETE_WHERE = 5
    }
}
