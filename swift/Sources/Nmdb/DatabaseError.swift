/// Why an operation failed. The message is for people. A program decides by ``kind``.
public struct DatabaseError: Error, Equatable, Sendable, CustomStringConvertible {
    /// What went wrong. The numbers are those in `nmdb-bridge`.
    public enum Kind: UInt8, Sendable {
        case other = 0
        case fileNotFound = 1
        case fileExists = 2
        case permissionDenied = 3
        case diskFull = 4
        case io = 5
        /// The file is no database or is damaged, or it is encrypted and no key was given.
        case invalidFile = 6
        /// The encryption key does not fit the file, or a page of the file is damaged. These look the same.
        case wrongKey = 7
        case unsupportedFile = 8
        /// The file is open with other settings.
        case alreadyOpen = 9
        /// The models do not fit the classes in the file. The version must be higher after a change of them.
        case schema = 10
        case query = 11
        case noSuchClass = 12
        case noSuchProperty = 13
        /// There is no object with this key.
        case notFound = 14
        /// There is already an object with this key.
        case duplicateKey = 15
        case typeMismatch = 16
        case outOfBounds = 17
        case tooLarge = 18
        case invalidArgument = 19
        /// The operation is not possible at this time, such as when the database is closed.
        case notAllowed = 20
    }

    public let kind: Kind
    public let message: String

    init(_ kind: Kind, _ message: String) {
        self.kind = kind
        self.message = message
    }

    /// Reads the number of the kind, and the text.
    init(_ answer: Answer) {
        let bytes = answer.bytes
        kind = bytes.first.flatMap(Kind.init(rawValue:)) ?? .other
        message = String(decoding: bytes.dropFirst(), as: UTF8.self)
    }

    public var description: String { message }
}
