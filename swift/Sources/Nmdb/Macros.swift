/// The objects of a struct are in the database.
///
/// ```swift
/// @Model
/// struct Note {
///     var id = UUID()
///     @Index var title: String
///     var isPinned = false
///     var folder: LinkTo<Folder>?
/// }
/// ```
///
/// The property `id` is the primary key: each object has another value, which never changes. It is an `Int`, a `String` or a `UUID`.
/// Each stored property is in the database. It can have one of these types:
///
/// - `Int`, `Int64`, `Int32`, `Int16`, `Bool`, `Float`, `Double`, `String`, `Data`, `Date`, `UUID`, `Decimal`, or an optional one
/// - an enum with a raw value that conforms to ``DatabaseValue``
/// - `LinkTo<T>?`, a link to an object of another model
/// - an optional struct with ``Part(_:)``
/// - an `Array`, a `Set` or a `Dictionary` with texts as keys, of these
///
/// - Parameter name: The name of the class in the file, if it is another one
@attached(member, names: named(Columns), named(databaseProperties))
@attached(
    extension, conformances: DatabaseModel,
    names: named(columns), named(databaseName), named(init), named(writeProperties)
)
public macro Model(_ name: String = "") = #externalMacro(module: "NmdbMacros", type: "ModelMacro")

/// An object of this struct is a part of the object that has it, and is deleted with it.
@attached(member, names: named(Columns), named(databaseProperties))
@attached(
    extension, conformances: DatabasePart,
    names: named(columns), named(databaseName), named(init), named(writeProperties)
)
public macro Part(_ name: String = "") = #externalMacro(module: "NmdbMacros", type: "PartMacro")

/// The property has an index, which makes queries for equal values fast.
@attached(peer)
public macro Index() = #externalMacro(module: "NmdbMacros", type: "MarkerMacro")

/// The property has an index of its words, which ``Column/hasWords(_:)`` needs.
@attached(peer)
public macro FullText() = #externalMacro(module: "NmdbMacros", type: "MarkerMacro")

/// The name of the property in older files. They get the new name when the version of the database is higher than that in the file.
@attached(peer)
public macro OldName(_ name: String) = #externalMacro(module: "NmdbMacros", type: "MarkerMacro")
