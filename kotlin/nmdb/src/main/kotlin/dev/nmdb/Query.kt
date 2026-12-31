package dev.nmdb

/**
 * Finds objects of a model. It is only a description: a [Database] or a [Transaction] runs it. Two that find the same are equal, so it can
 * be a key of `remember` in Compose.
 */
public class Query<T : Any, F : Any> internal constructor(
    internal val model: ModelType<T, F>,
    private val condition: Condition? = null,
    private val order: Order? = null,
    internal val skipped: Int = 0,
    internal val limit: Int = NO_LIMIT,
) {
    /** The objects that have this condition too. */
    public fun filter(condition: F.() -> Condition): Query<T, F> {
        val new = model.columns(Place.START).condition()
        return Query(model, this.condition?.and(new) ?: new, order, skipped, limit)
    }

    /** In another order. */
    public fun sorted(order: F.() -> Order): Query<T, F> =
        Query(model, condition, model.columns(Place.START).order(), skipped, limit)

    /** Not more than this number of objects. */
    public fun limit(count: Int): Query<T, F> {
        require(count >= 0) { "A limit cannot be negative" }
        return Query(model, condition, order, skipped, count)
    }

    /** Without this number of objects at the start. */
    public fun skip(count: Int): Query<T, F> {
        require(count >= 0) { "A number of objects cannot be negative" }
        return Query(model, condition, order, count, limit)
    }

    private val fragment: Fragment
        get() {
            val order = order?.let { Fragment(" SORT(") + it.fragment + ")" } ?: Fragment("")
            // An order needs a condition before it.
            return when {
                condition != null -> condition.fragment + order
                order.text.isEmpty() -> order
                else -> Fragment("TRUEPREDICATE") + order
            }
        }

    internal fun write(output: Output, classes: Classes) {
        output.u16(classes.numberOf(model))
        fragment.write(output)
        output.i32(skipped)
        output.i32(limit)
    }

    override fun equals(other: Any?): Boolean = other is Query<*, *> && model === other.model && fragment == other.fragment &&
        skipped == other.skipped && limit == other.limit

    override fun hashCode(): Int = fragment.hashCode()

    internal companion object {
        /** All bits of the number in the message are set. */
        const val NO_LIMIT = -1
    }
}
