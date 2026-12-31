package dev.nmdb

/** Why an operation failed. The text is for people. A program decides by [kind]. */
public class DatabaseException(public val kind: Kind, message: String) : RuntimeException(message) {
    /** What went wrong. The order is that of the numbers in `nmdb-bridge`. */
    public enum class Kind {
        OTHER,
        FILE_NOT_FOUND,
        FILE_EXISTS,
        PERMISSION_DENIED,
        DISK_FULL,
        IO,

        /** The file is no database or is damaged, or it is encrypted and no key was given. */
        INVALID_FILE,

        /** The encryption key does not fit the file, or a page of the file is damaged. These look the same. */
        WRONG_KEY,
        UNSUPPORTED_FILE,

        /** The file is open with other settings. */
        ALREADY_OPEN,

        /** The models do not fit the classes in the file. The version must be higher after a change of them. */
        SCHEMA,
        QUERY,
        NO_SUCH_CLASS,
        NO_SUCH_PROPERTY,

        /** There is no object with this key. */
        NOT_FOUND,

        /** There is already an object with this key. */
        DUPLICATE_KEY,
        TYPE_MISMATCH,
        OUT_OF_BOUNDS,
        TOO_LARGE,
        INVALID_ARGUMENT,

        /** The operation is not possible at this time, such as when the database is closed. */
        NOT_ALLOWED,
    }

    internal companion object {
        /** Reads the number of the kind, and the text. */
        fun of(bytes: ByteArray, end: Int): DatabaseException {
            val kind = Kind.entries.getOrElse(bytes[0].toInt()) { Kind.OTHER }
            return DatabaseException(kind, String(bytes, 1, end - 1, Charsets.UTF_8))
        }
    }
}
