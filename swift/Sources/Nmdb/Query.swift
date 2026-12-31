/// Finds objects of a model. It is only a description: a ``Database`` or a ``WriteTransaction`` runs it.
public struct Query<Model: DatabaseModel>: Hashable, Sendable {
    private var condition: Condition?
    private var order: Order?
    private(set) var skipped: UInt32 = 0
    private(set) var limit = UInt32.max

    init() {}

    /// The objects that have this condition too.
    public func filter<C: ConditionConvertible>(_ condition: (Model.Columns) -> C) -> Query {
        let new = condition(Model.columns(at: Place())).condition
        var query = self
        query.condition = self.condition.map { .and($0, new) } ?? new
        return query
    }

    /// In another order.
    public func sorted(_ order: (Model.Columns) -> Order) -> Query {
        var query = self
        query.order = order(Model.columns(at: Place()))
        return query
    }

    /// Not more than this number of objects.
    public func limit(_ count: Int) -> Query {
        var query = self
        query.limit = UInt32(clamping: count)
        return query
    }

    /// Without this number of objects at the start.
    public func skip(_ count: Int) -> Query {
        var query = self
        query.skipped = UInt32(clamping: count)
        return query
    }

    func write(to output: inout Output, _ classes: Classes) throws {
        if condition?.isMixed == true {
            throw DatabaseError(.query, "A condition in any { } can only have properties of the object that it is about")
        }
        output.add(number: try classes.number(of: Model.self))
        var fragment = condition?.fragment ?? Fragment("")
        if let order {
            // An order needs a condition before it.
            fragment = (condition == nil ? Fragment("TRUEPREDICATE") : fragment) + " SORT(" + order.fragment + ")"
        }
        try fragment.write(to: &output)
        output.add(number: skipped)
        output.add(number: limit)
    }
}
