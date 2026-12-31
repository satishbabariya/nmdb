/// A property of a class. It is for the code of the macros.
public struct Property {
    let name: String
    let oldName: String
    let type: FieldType
    let flags: UInt8

    public init<Value: DatabaseField>(
        _ name: String,
        _ type: Value.Type,
        isKey: Bool = false,
        isIndexed: Bool = false,
        isFullText: Bool = false,
        oldName: String = ""
    ) {
        self.name = name
        self.oldName = oldName
        self.type = type.fieldType
        flags = (self.type.isOptional ? 1 : 0) | (isIndexed ? 2 : 0) | (isFullText ? 4 : 0) | (isKey ? 8 : 0)
    }
}

/// A struct that the database knows. The macros make what it needs.
public protocol DatabaseStructure {
    /// The properties in conditions
    associatedtype Columns

    static var databaseName: String { get }
    static var databaseProperties: [Property] { get }
    static func columns(at place: Place) -> Columns
    init(from input: inout Input) throws
    func writeProperties(to output: inout Output)
}

/// A struct with the macro ``Model(_:)``.
public protocol DatabaseModel: DatabaseStructure, Identifiable, Sendable where ID: DatabaseKey {}

extension DatabaseModel {
    /// A link to this object, for a property of another one.
    public var link: LinkTo<Self> { LinkTo(id) }

    /// A query for all objects.
    public static var all: Query<Self> { Query() }

    /// A query for the objects with a condition: `Note.filter { $0.isPinned && $0.title.contains("milk") }`.
    public static func filter<C: ConditionConvertible>(_ condition: (Columns) -> C) -> Query<Self> {
        all.filter(condition)
    }

    /// A query for all objects in an order: `Note.sorted { $0.created.descending }`.
    public static func sorted(_ order: (Columns) -> Order) -> Query<Self> {
        all.sorted(order)
    }
}

/// A struct with the macro ``Part(_:)``.
public protocol DatabasePart: DatabaseStructure, DatabaseElement, Sendable {
    /// Reads the properties, after the tag.
    init(properties input: inout Input) throws
}

extension DatabasePart {
    public static var fieldType: FieldType { FieldType(12, target: Self.self) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.part)
        try self.init(properties: &input)
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.part)
        writeProperties(to: &output)
    }
}

/// A link to an object of a model. It has the primary key of the object, so a program can keep it, compare it, and send it elsewhere.
///
/// SwiftUI has a view with the name `Link`.
public struct LinkTo<Target: DatabaseModel>: Hashable, Sendable, Codable, DatabaseElement {
    let key: AnyKey

    private enum CodingKeys: CodingKey {
        case key
    }

    public init(from decoder: any Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        key = try values.decode(AnyKey.self, forKey: .key)
        if Target.ID(key) == nil {
            throw DecodingError.dataCorruptedError(forKey: .key, in: values, debugDescription: "This is no key of \(Target.self)")
        }
    }

    /// A link to the object with this primary key.
    public init(_ id: Target.ID) {
        key = id.anyKey
    }

    /// The primary key of the object.
    public var id: Target.ID {
        guard let id = Target.ID(key) else {
            preconditionFailure("The key \(key) is not one of \(Target.self)")
        }
        return id
    }

    public static var fieldType: FieldType { FieldType(11, target: Target.self) }

    public init(from input: inout Input) throws {
        key = try AnyKey(from: &input)
    }

    public func write(to output: inout Output) {
        key.write(to: &output)
    }
}
