package dev.nmdb

/**
 * The objects of a data class are in the database. The class needs a property with [Key], and KSP makes an object for queries with it:
 * `NoteModel` for the class `Note`.
 *
 * Each property of the constructor is in the database. It can have one of these types:
 *
 * - `Long`, `Int`, `Short`, `Boolean`, `Float`, `Double`, `String`, `ByteArray`, `java.math.BigDecimal`, `java.time.Instant`,
 *   `java.util.UUID`, and an enum, whose name is in the file. They can be `null` too.
 * - a [Link] to an object of another model, or `null`. The type must have the `?`.
 * - a class with [Part], or `null`. The type must have the `?`.
 * - a `List` or a `Map<String, …>` of these, or a `Set`, but not of parts. The collection cannot be `null`, and neither can links and parts in it.
 *
 * @property name the name of the class in the file, if it is another one
 */
@Target(AnnotationTarget.CLASS)
@Retention(AnnotationRetention.SOURCE)
public annotation class Model(val name: String = "")

/** An object of this data class is a part of the object that has it, and is deleted with it. It has no key. */
@Target(AnnotationTarget.CLASS)
@Retention(AnnotationRetention.SOURCE)
public annotation class Part(val name: String = "")

/** The property is the primary key: each object has another value, which never changes. */
@Target(AnnotationTarget.VALUE_PARAMETER)
@Retention(AnnotationRetention.SOURCE)
public annotation class Key

/** The property has an index, which makes queries for equal values fast. */
@Target(AnnotationTarget.VALUE_PARAMETER)
@Retention(AnnotationRetention.SOURCE)
public annotation class Index

/** The property has an index of its words, which [TextColumn.hasWords] needs. */
@Target(AnnotationTarget.VALUE_PARAMETER)
@Retention(AnnotationRetention.SOURCE)
public annotation class FullText

/**
 * The name of the property in older files. They get the new name when the version of the database is higher than that in the file.
 */
@Target(AnnotationTarget.VALUE_PARAMETER)
@Retention(AnnotationRetention.SOURCE)
public annotation class OldName(val name: String)
