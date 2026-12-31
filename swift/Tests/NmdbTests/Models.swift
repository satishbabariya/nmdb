import Foundation
import Nmdb

@Model
struct Folder: Equatable {
    var id: Int
    var name: String
    var parent: LinkTo<Folder>?
}

enum Color: String, DatabaseValue {
    case red, blue
}

@Part
struct Corner: Equatable {
    var x: Int
}

@Part
struct Place: Equatable {
    var name: String
    var height: Double?
    var corners: [Corner] = []
}

@Model
struct Note: Equatable {
    var id: Int
    @Index var title: String = ""
    @FullText var body: String = ""
    var isPinned = false
    var created = Date(timeIntervalSince1970: 0)
    var size: Int?
    var folder: LinkTo<Folder>?
    var folders: [LinkTo<Folder>] = []
    var tags: Set<String> = []
    var counts: [String: Int] = [:]
    var place: Place?
    var places: [Place] = []
    // A word of the language of queries
    var any = ""
    var `in`: Color = Color.red

    /// This is not in the database.
    var summary: String { "\(title): \(body)" }
}

/// All other types
@Model("All")
struct Everything: Equatable {
    var id = UUID()
    var small: Int16
    var medium: Int32
    var large: Int64
    var float: Float
    var double: Double
    var decimal: Decimal
    var data: Data
    var color: Color?
    var flag: Bool?
    var dates: [Date?]
    var texts: [String: String?]
    var links: [String: LinkTo<Folder>]
    var parts: [String: Corner]
    var ids: Set<UUID>
}

@Model("Person")
struct PersonBefore {
    var id: String
    var name: String
}

@Model("Person")
struct PersonAfter: Equatable {
    var id: String
    @OldName("name") var fullName: String
    var age: Int
}

enum State: Int, DatabaseValue {
    case off, on
}

/// A struct that other modules see, with a property that they do not.
@Model("A \"name\" \\ with $signs")
public struct Odd {
    public var `id`: Int
    var state: State = State.off
    private var secret = 0

    init(id: Int, state: State) {
        self.id = id
        self.state = state
    }
}
