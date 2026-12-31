import Foundation

/// The classes of a database, in the order of their numbers.
// It is only changed while it is made, and types do not change.
public struct Classes: @unchecked Sendable {
    private var numbers: [ObjectIdentifier: UInt16] = [:]
    private var all: [any DatabaseStructure.Type] = []

    init(_ models: [any DatabaseModel.Type]) {
        for model in models {
            add(model)
        }
    }

    /// Adds a class, and all that it has links to or parts of.
    private mutating func add(_ type: any DatabaseStructure.Type) {
        guard numbers[ObjectIdentifier(type)] == nil else { return }
        numbers[ObjectIdentifier(type)] = UInt16(all.count)
        all.append(type)
        for property in type.databaseProperties {
            if let target = property.type.target {
                add(target)
            }
        }
    }

    func number(of type: any DatabaseStructure.Type) throws -> UInt16 {
        guard let number = numbers[ObjectIdentifier(type)] else {
            throw DatabaseError(.noSuchClass, "The database was opened without the model \(type)")
        }
        return number
    }

    func write(to output: inout Output) {
        output.add(number: UInt16(all.count))
        for type in all {
            output.add(text: type.databaseName)
            output.add(byte: type is any DatabasePart.Type ? 1 : 0)
            output.add(number: UInt16(type.databaseProperties.count))
            for property in type.databaseProperties {
                output.add(text: property.name)
                output.add(text: property.oldName)
                output.add(byte: property.type.number)
                output.add(byte: property.flags)
                output.add(byte: property.type.collection)
                output.add(text: property.type.target?.databaseName ?? "")
            }
        }
    }
}

enum Request {
    static let rows: UInt8 = 1
    static let count: UInt8 = 2
    static let find: UInt8 = 3
    static let min: UInt8 = 4
    static let max: UInt8 = 5
    static let sum: UInt8 = 6
    static let average: UInt8 = 7

    static func query<T>(_ what: UInt8, _ query: Query<T>, _ classes: Classes, column: String? = nil) throws -> [UInt8] {
        var output = Output()
        output.add(byte: what)
        if let column {
            output.add(text: column)
        }
        try query.write(to: &output, classes)
        return output.bytes
    }

    static func find<T: DatabaseModel>(_ type: T.Type, _ id: T.ID, _ classes: Classes) throws -> [UInt8] {
        var output = Output()
        output.add(byte: find)
        output.add(number: try classes.number(of: type))
        id.write(to: &output)
        return output.bytes
    }
}

/// What can be read from a ``Database``, and in a ``WriteTransaction``. Objects are copies: they stay as they are when the database changes.
public protocol Reads {
    /// It is for the functions of this protocol.
    func _read(_ request: [UInt8]) throws -> Input
    var _classes: Classes { get }
}

extension Reads {
    /// The objects that a query finds.
    public func fetch<T>(_ query: Query<T>) throws -> [T] {
        var input = try _read(try Request.query(Request.rows, query, _classes))
        return try input.objects()
    }

    /// The first object that a query finds.
    public func first<T>(_ query: Query<T>) throws -> T? {
        try fetch(query.limit == 0 ? query : query.limit(1)).first
    }

    /// How many objects a query finds.
    public func count<T>(_ query: Query<T>) throws -> Int {
        var input = try _read(try Request.query(Request.count, query, _classes))
        return Int(try input.number(UInt64.self))
    }

    /// The object with this primary key.
    public func find<T: DatabaseModel>(_ type: T.Type, _ id: T.ID) throws -> T? {
        var input = try _read(try Request.find(type, id, _classes))
        return try input.objects().first
    }

    /// The object that a link is to.
    public func find<T>(_ link: LinkTo<T>?) throws -> T? {
        try link.flatMap { try find(T.self, $0.id) }
    }

    /// The smallest value of a property in the objects that a query finds. It is `nil` if there is none.
    public func min<T, Value: OrderedValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value>) throws -> Value? {
        try aggregate(Request.min, query, column(T.columns(at: Place())).path)
    }

    /// The smallest value of a property in the objects that a query finds. It is `nil` if there is none.
    public func min<T, Value: OrderedValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value?>) throws -> Value? {
        try aggregate(Request.min, query, column(T.columns(at: Place())).path)
    }

    /// The largest value of a property in the objects that a query finds. It is `nil` if there is none.
    public func max<T, Value: OrderedValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value>) throws -> Value? {
        try aggregate(Request.max, query, column(T.columns(at: Place())).path)
    }

    /// The largest value of a property in the objects that a query finds. It is `nil` if there is none.
    public func max<T, Value: OrderedValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value?>) throws -> Value? {
        try aggregate(Request.max, query, column(T.columns(at: Place())).path)
    }

    public func sum<T, Value: NumberValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value>) throws -> Value.Sum {
        guard let sum: Value.Sum = try aggregate(Request.sum, query, column(T.columns(at: Place())).path) else {
            throw DatabaseError(.other, "The library returned no sum")
        }
        return sum
    }

    /// The average of the values that are not `nil`. It is `nil` if there is none.
    public func average<T, Value: NumberValue>(_ query: Query<T>, _ column: (T.Columns) -> Column<Value>) throws -> Double? {
        let path = column(T.columns(at: Place())).path
        guard Value.fieldType.number == Tag.decimal else {
            return try aggregate(Request.average, query, path)
        }
        let average: Decimal? = try aggregate(Request.average, query, path)
        return average.flatMap { Double($0.description) }
    }

    private func aggregate<T, Value: DatabaseElement>(_ what: UInt8, _ query: Query<T>, _ path: Fragment) throws -> Value? {
        let name = path.text.dropFirst().dropLast()
        guard !name.contains("`"), path.arguments.isEmpty else {
            throw DatabaseError(.query, "\(path.text) is not a property of the objects themselves")
        }
        var input = try _read(try Request.query(what, query, _classes, column: String(name)))
        return try input.next()
    }
}
