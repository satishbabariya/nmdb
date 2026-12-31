/// A part of a query with its arguments.
struct Fragment: Hashable, Sendable {
    /// The mark for the next argument. The final text has its number there.
    static let argument: Character = "\u{1}"

    var text: String
    var arguments: [[UInt8]] = []

    init(_ text: String) {
        self.text = text
    }

    init(value: (inout Output) -> Void) {
        var output = Output()
        value(&output)
        text = String(Self.argument)
        arguments = [output.bytes]
    }

    static func + (left: Fragment, right: Fragment) -> Fragment {
        var both = left
        both.text += right.text
        both.arguments += right.arguments
        return both
    }

    static func + (left: Fragment, right: String) -> Fragment {
        left + Fragment(right)
    }

    static func + (left: String, right: Fragment) -> Fragment {
        Fragment(left) + right
    }

    func write(to output: inout Output) throws {
        guard let count = UInt16(exactly: arguments.count) else {
            throw DatabaseError(.tooLarge, "A query has more than \(UInt16.max) values")
        }
        var numbered = ""
        var next = 0
        for character in text {
            if character == Self.argument {
                numbered += "$\(next)"
                next += 1
            } else {
                numbered.append(character)
            }
        }
        output.add(text: numbered)
        output.add(number: count)
        for argument in arguments {
            output.bytes += argument
        }
    }
}

/// Where the object is whose columns these are. It is for the code of the macros.
public struct Place {
    var prefix = Fragment("")
    /// The object that the prefix starts at: 0 for that of the query, and more for one in `any`.
    var root = 0
}

/// What `filter` takes: a ``Condition``, or a property that is a `Bool`.
public protocol ConditionConvertible {
    var condition: Condition { get }
}

/// Which objects a query finds. Conditions are joined with `&&` and `||`, and `!` is the opposite of one.
public struct Condition: ConditionConvertible, Hashable, Sendable {
    var fragment: Fragment
    /// The objects that the condition is about. See ``Place``.
    var roots: Set<Int>
    /// The condition in an `any` is also about another object, which a query cannot do.
    var isMixed = false

    public var condition: Condition { self }

    private static func join(_ left: Condition, _ word: String, _ right: Condition) -> Condition {
        Condition(
            fragment: "(" + left.fragment + word + right.fragment + ")",
            roots: left.roots.union(right.roots),
            isMixed: left.isMixed || right.isMixed
        )
    }

    static func and(_ left: Condition, _ right: Condition) -> Condition { join(left, " AND ", right) }

    static func or(_ left: Condition, _ right: Condition) -> Condition { join(left, " OR ", right) }

    var opposite: Condition {
        Condition(fragment: "NOT (" + fragment + ")", roots: roots, isMixed: isMixed)
    }
}

public func && <A: ConditionConvertible, B: ConditionConvertible>(left: A, right: B) -> Condition {
    .and(left.condition, right.condition)
}

public func || <A: ConditionConvertible, B: ConditionConvertible>(left: A, right: B) -> Condition {
    .or(left.condition, right.condition)
}

public prefix func ! <A: ConditionConvertible>(condition: A) -> Condition {
    condition.condition.opposite
}

/// In which order a query returns objects.
public struct Order: Hashable, Sendable {
    let fragment: Fragment

    /// The order of those that are the same in this one.
    public func then(_ next: Order) -> Order {
        Order(fragment: fragment + ", " + next.fragment)
    }
}

/// A property in a condition or an order.
public struct Column<Value> {
    let path: Fragment
    let root: Int
    /// The path ends with a key of a dictionary, so there can be no value at all.
    var isElement = false

    /// It is for the code of the macros.
    public init(_ place: Place, _ name: String) {
        path = place.prefix + "`\(name)`"
        root = place.root
    }

    init(path: Fragment, root: Int, isElement: Bool = false) {
        self.path = path
        self.root = root
        self.isElement = isElement
    }

    /// The smallest values first.
    public var ascending: Order { Order(fragment: path + " ASC") }

    /// The largest values first.
    public var descending: Order { Order(fragment: path + " DESC") }

    func compare(_ word: String, _ value: some DatabaseField) -> Condition {
        compare(word, Fragment { value.write(to: &$0) })
    }

    func compare(_ word: String, _ value: Fragment) -> Condition {
        Condition(fragment: path + " \(word) " + value, roots: [root])
    }

    func isEqual(_ value: some DatabaseValue) -> Condition {
        let value = Fragment { value.write(to: &$0) }
        return value.arguments == [[Tag.null]] ? isNull(true) : compare("==", value)
    }

    func isDifferent(_ value: some DatabaseValue) -> Condition {
        let value = Fragment { value.write(to: &$0) }
        if value.arguments == [[Tag.null]] {
            return isNull(false)
        }
        // A dictionary without elements has no value for a key, not even a null, and a comparison with that is false.
        return isElement ? compare("==", value).opposite : compare("!=", value)
    }

    func isNull(_ isNull: Bool) -> Condition {
        let null = Fragment { $0.add(byte: Tag.null) }
        if isNull && isElement {
            return compare("!=", null).opposite
        }
        return compare(isNull ? "==" : "!=", null)
    }

    /// The columns at the end of the path.
    var inside: Place { Place(prefix: path + ".", root: root) }

    func elementCount() -> Column<Int> { Column<Int>(path: path + ".@count", root: root) }

    /// One of the objects at the path has a condition.
    func anyObject<T: DatabaseStructure, C: ConditionConvertible>(_ type: T.Type, _ condition: (T.Columns) -> C) -> Condition {
        let variable = root + 1
        let inner = condition(T.columns(at: Place(prefix: Fragment("$x\(variable)."), root: variable))).condition
        return Condition(
            fragment: "SUBQUERY(" + path + ", $x\(variable), " + inner.fragment + ").@count > 0",
            roots: [root],
            isMixed: inner.isMixed || !inner.roots.isSubset(of: [variable])
        )
    }

    func anyValue(_ value: some DatabaseField) -> Condition {
        Condition(fragment: "ANY " + path + " == " + Fragment { value.write(to: &$0) }, roots: [root])
    }

    func anyLink<T>(_ link: LinkTo<T>) -> Condition {
        Condition(fragment: "ANY " + path + ".`id` == " + Fragment { link.write(to: &$0) }, roots: [root])
    }
}

extension Column: ConditionConvertible where Value == Bool {
    public var condition: Condition { compare("==", true) }
}

// MARK: Values

public func == <Value: DatabaseValue>(column: Column<Value>, value: Value) -> Condition {
    column.isEqual(value)
}

public func != <Value: DatabaseValue>(column: Column<Value>, value: Value) -> Condition {
    column.isDifferent(value)
}

public func == <Value: DatabaseValue>(column: Column<Value?>, value: Value?) -> Condition {
    column.isEqual(value)
}

public func != <Value: DatabaseValue>(column: Column<Value?>, value: Value?) -> Condition {
    column.isDifferent(value)
}

public func < <Value: OrderedValue>(column: Column<Value>, value: Value) -> Condition { column.compare("<", value) }
public func <= <Value: OrderedValue>(column: Column<Value>, value: Value) -> Condition { column.compare("<=", value) }
public func > <Value: OrderedValue>(column: Column<Value>, value: Value) -> Condition { column.compare(">", value) }
public func >= <Value: OrderedValue>(column: Column<Value>, value: Value) -> Condition { column.compare(">=", value) }
public func < <Value: OrderedValue>(column: Column<Value?>, value: Value) -> Condition { column.compare("<", value) }
public func <= <Value: OrderedValue>(column: Column<Value?>, value: Value) -> Condition { column.compare("<=", value) }
public func > <Value: OrderedValue>(column: Column<Value?>, value: Value) -> Condition { column.compare(">", value) }
public func >= <Value: OrderedValue>(column: Column<Value?>, value: Value) -> Condition { column.compare(">=", value) }

extension Column where Value: DatabaseValue {
    /// The value is one of these.
    public func isOne(of values: some Sequence<Value>) -> Condition {
        let conditions = values.map { isEqual($0) }
        guard let first = conditions.first else {
            return Condition(fragment: Fragment("FALSEPREDICATE"), roots: [])
        }
        return conditions.dropFirst().reduce(first, Condition.or)
    }
}

// MARK: Texts

extension Column where Value: TextValue {
    public func contains(_ text: String) -> Condition { compare("CONTAINS", text) }

    public func hasPrefix(_ text: String) -> Condition { compare("BEGINSWITH", text) }

    public func hasSuffix(_ text: String) -> Condition { compare("ENDSWITH", text) }

    /// `?` in the pattern is any character, and `*` any text.
    public func like(_ pattern: String) -> Condition { compare("LIKE", pattern) }

    /// The text has all of these words. `word*` is the start of one, and `-word` must not be there. The property must have
    /// ``FullText()``.
    public func hasWords(_ words: String) -> Condition { compare("TEXT", words) }

    /// The same functions, for which capital letters are as small ones.
    public var ignoringCase: IgnoringCase { IgnoringCase(column: Column<String>(path: path, root: root)) }
}

/// A text whose capital letters count as small ones.
public struct IgnoringCase {
    let column: Column<String>

    public func equals(_ text: String) -> Condition { column.compare("==[c]", text) }

    public func contains(_ text: String) -> Condition { column.compare("CONTAINS[c]", text) }

    public func hasPrefix(_ text: String) -> Condition { column.compare("BEGINSWITH[c]", text) }

    public func hasSuffix(_ text: String) -> Condition { column.compare("ENDSWITH[c]", text) }

    public func like(_ pattern: String) -> Condition { column.compare("LIKE[c]", pattern) }
}

// MARK: Links

/// `LinkTo<T>?`
public protocol OptionalLink {
    associatedtype Target: DatabaseModel
}

/// `LinkTo<T>`
public protocol AnyLink {
    associatedtype Target: DatabaseModel
}

extension LinkTo: AnyLink {}

extension Optional: OptionalLink where Wrapped: AnyLink {
    public typealias Target = Wrapped.Target
}

extension Column where Value: OptionalLink {
    /// The properties of the object that the link is to. A condition for them is false if there is no link.
    public var linked: Value.Target.Columns { Value.Target.columns(at: inside) }
}

public func == <T>(column: Column<LinkTo<T>?>, link: LinkTo<T>?) -> Condition {
    guard let link else { return column.isNull(true) }
    return Condition(fragment: column.path + ".`id` == " + Fragment { link.write(to: &$0) }, roots: [column.root])
}

public func != <T>(column: Column<LinkTo<T>?>, link: LinkTo<T>?) -> Condition {
    (column == link).opposite
}

// MARK: Parts

/// An optional struct with ``Part(_:)``
public protocol OptionalPart {
    associatedtype PartType: DatabasePart
}

extension Optional: OptionalPart where Wrapped: DatabasePart {
    public typealias PartType = Wrapped
}

extension Column where Value: OptionalPart {
    /// The properties of the part.
    public var part: Value.PartType.Columns { Value.PartType.columns(at: inside) }

    /// There is no part.
    public var isMissing: Condition { isNull(true) }
}

// MARK: Collections

extension Column {
    /// The number of elements.
    public func count<Element>() -> Column<Int> where Value == [Element] { elementCount() }

    /// The number of elements.
    public func count<Element>() -> Column<Int> where Value == Set<Element> { elementCount() }

    /// The number of elements.
    public func count<Element>() -> Column<Int> where Value == [String: Element] { elementCount() }

    public func contains<Element: DatabaseValue>(_ value: Element) -> Condition where Value == [Element] { anyValue(value) }

    public func contains<Element: DatabaseValue>(_ value: Element) -> Condition where Value == Set<Element> { anyValue(value) }

    public func contains<T>(_ link: LinkTo<T>) -> Condition where Value == [LinkTo<T>] { anyLink(link) }

    public func contains<T>(_ link: LinkTo<T>) -> Condition where Value == Set<LinkTo<T>> { anyLink(link) }

    /// One of the objects has the condition, which can only have properties of that object. The query fails otherwise.
    public func any<T, C: ConditionConvertible>(_ condition: (T.Columns) -> C) -> Condition where Value == [LinkTo<T>] {
        anyObject(T.self, condition)
    }

    /// One of the objects has the condition, which can only have properties of that object. The query fails otherwise.
    public func any<T, C: ConditionConvertible>(_ condition: (T.Columns) -> C) -> Condition where Value == Set<LinkTo<T>> {
        anyObject(T.self, condition)
    }

    /// One of the parts has the condition, which can only have properties of that part. The query fails otherwise.
    public func any<T: DatabasePart, C: ConditionConvertible>(_ condition: (T.Columns) -> C) -> Condition where Value == [T] {
        anyObject(T.self, condition)
    }

    public func containsKey<Element>(_ key: String) -> Condition where Value == [String: Element] {
        Condition(fragment: "ANY " + path + ".@keys == " + Fragment { key.write(to: &$0) }, roots: [root])
    }

    /// The value for a key. It is `nil` if there is none.
    public subscript<Element: DatabaseValue>(key: String) -> Column<Element?> where Value == [String: Element] {
        element(key)
    }

    /// The value for a key. It is `nil` if there is none.
    public subscript<Element: DatabaseValue>(key: String) -> Column<Element?> where Value == [String: Element?] {
        element(key)
    }

    private func element<Element>(_ key: String) -> Column<Element> {
        Column<Element>(path: path + "[" + Fragment { key.write(to: &$0) } + "]", root: root, isElement: true)
    }
}
