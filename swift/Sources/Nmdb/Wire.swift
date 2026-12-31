// The bytes that `nmdb-bridge` reads and writes. Its file `wire.rs` describes them.

import CNmdb
import Foundation

enum Tag {
    static let null: UInt8 = 0
    static let int: UInt8 = 1
    static let bool: UInt8 = 2
    static let float: UInt8 = 3
    static let double: UInt8 = 4
    static let string: UInt8 = 5
    static let binary: UInt8 = 6
    static let timestamp: UInt8 = 7
    static let uuid: UInt8 = 9
    static let decimal: UInt8 = 10
    static let list: UInt8 = 11
    static let map: UInt8 = 12
    static let part: UInt8 = 13
}

/// A message to the library.
public struct Output {
    var bytes: [UInt8] = []

    init() {}

    mutating func add(byte: UInt8) {
        bytes.append(byte)
    }

    mutating func add(number: some FixedWidthInteger) {
        withUnsafeBytes(of: number.littleEndian) { bytes.append(contentsOf: $0) }
    }

    mutating func add(count: Int) {
        // A message with more bytes cannot be made: the memory of the elements is larger than the numbers.
        add(number: UInt32(count))
    }

    mutating func add(text: String) {
        var text = text
        text.withUTF8 {
            add(count: $0.count)
            bytes.append(contentsOf: $0)
        }
    }

    mutating func add(data: Data) {
        add(count: data.count)
        bytes.append(contentsOf: data)
    }

    /// Adds a property. It is for the code of the macros.
    public mutating func add(_ value: some DatabaseField) {
        value.write(to: &self)
    }
}

/// The bytes of an answer.
final class Answer: @unchecked Sendable {
    let bytes: UnsafeBufferPointer<UInt8>
    private let release: () -> Void

    /// Takes the bytes that the library gave to the caller.
    init(_ owned: nmdb_bytes) {
        bytes = UnsafeBufferPointer(start: owned.data, count: owned.len)
        release = { nmdb_free(owned) }
    }

    /// Copies bytes that are only there during a call.
    init(copying source: UnsafeBufferPointer<UInt8>) {
        let copy = UnsafeMutableBufferPointer<UInt8>.allocate(capacity: source.count)
        _ = copy.initialize(from: source)
        bytes = UnsafeBufferPointer(copy)
        release = { copy.deallocate() }
    }

    deinit {
        release()
    }

    /// Calls a function of the library that takes bytes. Throws its error.
    static func of(
        _ message: [UInt8],
        _ function: (UnsafePointer<UInt8>?, Int, UnsafeMutablePointer<nmdb_bytes>) -> Bool
    ) throws -> Answer {
        var bytes = nmdb_bytes()
        let isOk = message.withUnsafeBufferPointer { function($0.baseAddress, $0.count, &bytes) }
        let answer = Answer(bytes)
        if !isOk {
            throw DatabaseError(answer)
        }
        return answer
    }
}

/// Reads an answer from its start.
public struct Input {
    private let answer: Answer
    private var position = 0

    init(_ answer: Answer) {
        self.answer = answer
    }

    /// The next bytes. They are there as long as this exists.
    private mutating func take(_ count: Int) throws -> UnsafeRawBufferPointer {
        guard count >= 0, count <= answer.bytes.count - position else {
            throw DatabaseError(.other, "An answer of the library is too short")
        }
        defer { position += count }
        return UnsafeRawBufferPointer(rebasing: UnsafeRawBufferPointer(answer.bytes)[position..<position + count])
    }

    mutating func number<T: FixedWidthInteger>(_ type: T.Type = T.self) throws -> T {
        let bytes = try take(MemoryLayout<T>.size)
        return T(littleEndian: bytes.loadUnaligned(as: T.self))
    }

    mutating func count() throws -> Int {
        Int(try number(UInt32.self))
    }

    mutating func text() throws -> String {
        String(decoding: try take(try count()), as: UTF8.self)
    }

    mutating func data() throws -> Data {
        Data(try take(try count()))
    }

    mutating func uuid() throws -> UUID {
        UUID(uuid: try take(16).loadUnaligned(as: uuid_t.self))
    }

    /// Takes the tag of a value that must be there.
    mutating func expect(_ tag: UInt8) throws {
        let found = try number(UInt8.self)
        guard found == tag else {
            let message = found == Tag.null
                ? "A property has no value, but its type in Swift needs one"
                : "The library returned a value of the type \(found), not \(tag)"
            throw DatabaseError(.typeMismatch, message)
        }
    }

    /// Takes a null. If the next value is another one, nothing is taken.
    mutating func takeNull() throws -> Bool {
        var next = self
        guard try next.number(UInt8.self) == Tag.null else { return false }
        self = next
        return true
    }

    /// Reads a property. It is for the code of the macros.
    public mutating func next<Value: DatabaseField>() throws -> Value {
        try Value(from: &self)
    }

    /// Reads all objects.
    mutating func objects<T: DatabaseModel>() throws -> [T] {
        var objects: [T] = []
        let count = try count()
        objects.reserveCapacity(count)
        for _ in 0..<count {
            objects.append(try T(from: &self))
        }
        return objects
    }
}
