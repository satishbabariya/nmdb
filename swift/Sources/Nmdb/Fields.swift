import Foundation

/// How a type of Swift is in the database.
public struct FieldType {
    let number: UInt8
    var isOptional = false
    var collection: UInt8 = 0
    /// The class of a link or a part
    var target: (any DatabaseStructure.Type)?

    init(_ number: UInt8, target: (any DatabaseStructure.Type)? = nil) {
        self.number = number
        self.target = target
    }

    func collection(_ number: UInt8) -> FieldType {
        var type = self
        type.collection = number
        return type
    }
}

/// A type that a property can have.
public protocol DatabaseField {
    static var fieldType: FieldType { get }
    init(from input: inout Input) throws
    func write(to output: inout Output)
}

/// A type that a property can have, also as an optional or in a collection.
public protocol DatabaseElement: DatabaseField {}

/// A value that is not another object. An enum with a raw value conforms to it without more code:
///
/// ```swift
/// enum Color: String, DatabaseValue { case red, blue }
/// ```
public protocol DatabaseValue: DatabaseElement {}

/// A value with an order: a number or a date.
public protocol OrderedValue: DatabaseValue {}

/// A number, or an optional one.
public protocol NumberValue: DatabaseValue {
    associatedtype Sum: DatabaseValue
}

/// A text, or an optional one.
public protocol TextValue: DatabaseValue {}

/// The type of a primary key.
public protocol DatabaseKey: DatabaseValue, Hashable, Sendable {
    init?(_ key: AnyKey)
    var anyKey: AnyKey { get }
}

/// The primary key of an object of any class.
public enum AnyKey: Hashable, Sendable, Codable {
    case int(Int64)
    case string(String)
    case uuid(UUID)
}

extension AnyKey {
    init(from input: inout Input) throws {
        var next = input
        switch try next.number(UInt8.self) {
        case Tag.int: self = .int(try Int64(from: &input))
        case Tag.string: self = .string(try String(from: &input))
        case Tag.uuid: self = .uuid(try UUID(from: &input))
        default: throw DatabaseError(.typeMismatch, "A link has no key")
        }
    }

    func write(to output: inout Output) {
        switch self {
        case .int(let value): value.write(to: &output)
        case .string(let value): value.write(to: &output)
        case .uuid(let value): value.write(to: &output)
        }
    }
}

extension DatabaseField where Self: FixedWidthInteger {
    public static var fieldType: FieldType { FieldType(Tag.int) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.int)
        let number = try input.number(Int64.self)
        guard let value = Self(exactly: number) else {
            throw DatabaseError(.typeMismatch, "\(number) is too large for the type \(Self.self)")
        }
        self = value
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.int)
        output.add(number: Int64(self))
    }
}

extension Int: OrderedValue, NumberValue, DatabaseKey {
    public typealias Sum = Int

    public init?(_ key: AnyKey) {
        guard case .int(let value) = key else { return nil }
        self.init(exactly: value)
    }

    public var anyKey: AnyKey { .int(Int64(self)) }
}

extension Int64: OrderedValue, NumberValue, DatabaseKey {
    public typealias Sum = Int64

    public init?(_ key: AnyKey) {
        guard case .int(let value) = key else { return nil }
        self = value
    }

    public var anyKey: AnyKey { .int(self) }
}

extension Int32: OrderedValue, NumberValue {
    public typealias Sum = Int64
}

extension Int16: OrderedValue, NumberValue {
    public typealias Sum = Int64
}

extension Bool: DatabaseValue {
    public static var fieldType: FieldType { FieldType(Tag.bool) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.bool)
        self = try input.number(UInt8.self) != 0
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.bool)
        output.add(byte: self ? 1 : 0)
    }
}

extension Float: OrderedValue, NumberValue {
    public typealias Sum = Double

    public static var fieldType: FieldType { FieldType(Tag.float) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.float)
        self.init(bitPattern: try input.number(UInt32.self))
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.float)
        output.add(number: bitPattern)
    }
}

extension Double: OrderedValue, NumberValue {
    public typealias Sum = Double

    public static var fieldType: FieldType { FieldType(Tag.double) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.double)
        self.init(bitPattern: try input.number(UInt64.self))
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.double)
        output.add(number: bitPattern)
    }
}

extension Decimal: OrderedValue, NumberValue {
    public typealias Sum = Decimal

    public static var fieldType: FieldType { FieldType(Tag.decimal) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.decimal)
        let text = try input.text()
        guard let value = Decimal(string: text, locale: Locale(identifier: "en_US_POSIX")) else {
            throw DatabaseError(.typeMismatch, "\(text) is no Decimal")
        }
        self = value
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.decimal)
        output.add(text: description)
    }
}

extension String: TextValue, DatabaseKey {
    public static var fieldType: FieldType { FieldType(Tag.string) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.string)
        self = try input.text()
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.string)
        output.add(text: self)
    }

    public init?(_ key: AnyKey) {
        guard case .string(let value) = key else { return nil }
        self = value
    }

    public var anyKey: AnyKey { .string(self) }
}

extension Data: DatabaseValue {
    public static var fieldType: FieldType { FieldType(Tag.binary) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.binary)
        self = try input.data()
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.binary)
        output.add(data: self)
    }
}

extension Date: OrderedValue {
    public static var fieldType: FieldType { FieldType(Tag.timestamp) }

    /// The seconds from 1970, where the database counts from, to 2001, where `Date` does.
    private static let offset: Int64 = 978_307_200

    public init(from input: inout Input) throws {
        try input.expect(Tag.timestamp)
        let seconds = try input.number(Int64.self)
        let nanoseconds = try input.number(Int32.self)
        self.init(timeIntervalSinceReferenceDate: Double(seconds) - Double(Self.offset) + Double(nanoseconds) / 1e9)
    }

    /// A date that is too far away for the database becomes the last one that it can have.
    public func write(to output: inout Output) {
        let whole = timeIntervalSinceReferenceDate.rounded(.down)
        let limit = 9e18
        var seconds = Int64(whole.isNaN ? 0 : min(max(whole, -limit), limit)) + Self.offset
        let fraction = timeIntervalSinceReferenceDate - whole
        var nanoseconds = fraction.isFinite ? Int32((fraction * 1e9).rounded()) : 0
        if nanoseconds == 1_000_000_000 {
            seconds += 1
            nanoseconds = 0
        }
        // Both numbers have the same sign in the database.
        if seconds < 0 && nanoseconds > 0 {
            seconds += 1
            nanoseconds -= 1_000_000_000
        }
        output.add(byte: Tag.timestamp)
        output.add(number: seconds)
        output.add(number: nanoseconds)
    }
}

extension UUID: DatabaseKey {
    public static var fieldType: FieldType { FieldType(Tag.uuid) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.uuid)
        self = try input.uuid()
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.uuid)
        withUnsafeBytes(of: uuid) { output.bytes.append(contentsOf: $0) }
    }

    public init?(_ key: AnyKey) {
        guard case .uuid(let value) = key else { return nil }
        self = value
    }

    public var anyKey: AnyKey { .uuid(self) }
}

extension DatabaseValue where Self: RawRepresentable, RawValue: DatabaseValue {
    public static var fieldType: FieldType { RawValue.fieldType }

    public init(from input: inout Input) throws {
        let raw = try RawValue(from: &input)
        guard let value = Self(rawValue: raw) else {
            throw DatabaseError(.typeMismatch, "The type \(Self.self) has no \(raw)")
        }
        self = value
    }

    public func write(to output: inout Output) {
        rawValue.write(to: &output)
    }
}

extension Optional: DatabaseField where Wrapped: DatabaseElement {
    public static var fieldType: FieldType {
        var type = Wrapped.fieldType
        type.isOptional = true
        return type
    }

    public init(from input: inout Input) throws {
        self = try input.takeNull() ? nil : try Wrapped(from: &input)
    }

    public func write(to output: inout Output) {
        if let self {
            self.write(to: &output)
        } else {
            output.add(byte: Tag.null)
        }
    }
}

// A link or a part in a collection cannot be missing.
extension Optional: DatabaseElement where Wrapped: DatabaseValue {}
extension Optional: DatabaseValue where Wrapped: DatabaseValue {}
extension Optional: TextValue where Wrapped: TextValue {}
extension Optional: NumberValue where Wrapped: NumberValue {
    public typealias Sum = Wrapped.Sum
}

/// Reads the elements of a list or a set.
private func elements<Element: DatabaseElement>(from input: inout Input) throws -> [Element] {
    try input.expect(Tag.list)
    let count = try input.count()
    var elements: [Element] = []
    elements.reserveCapacity(count)
    for _ in 0..<count {
        elements.append(try Element(from: &input))
    }
    return elements
}

extension Array: DatabaseField where Element: DatabaseElement {
    public static var fieldType: FieldType { Element.fieldType.collection(1) }

    public init(from input: inout Input) throws {
        self = try elements(from: &input)
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.list)
        output.add(count: count)
        for element in self {
            element.write(to: &output)
        }
    }
}

extension Set: DatabaseField where Element: DatabaseElement {
    public static var fieldType: FieldType { Element.fieldType.collection(2) }

    public init(from input: inout Input) throws {
        self.init(try elements(from: &input) as [Element])
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.list)
        output.add(count: count)
        for element in self {
            element.write(to: &output)
        }
    }
}

extension Dictionary: DatabaseField where Key == String, Value: DatabaseElement {
    public static var fieldType: FieldType { Value.fieldType.collection(3) }

    public init(from input: inout Input) throws {
        try input.expect(Tag.map)
        let count = try input.count()
        self.init(minimumCapacity: count)
        for _ in 0..<count {
            let key = try input.text()
            self[key] = try Value(from: &input)
        }
    }

    public func write(to output: inout Output) {
        output.add(byte: Tag.map)
        output.add(count: count)
        for (key, value) in self {
            output.add(text: key)
            value.write(to: &output)
        }
    }
}
