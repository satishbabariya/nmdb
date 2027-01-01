export class NmdbError extends Error {
  /** `kind` is a name for programs, such as `"duplicateKey"`. The message is for people. */
  constructor(kind, message) {
    super(message);
    this.name = "NmdbError";
    this.kind = kind;
  }
}

/** The form of an error for messages between tabs and workers, which copy only the message of an `Error`. */
export function toPlain(error) {
  return { kind: error.kind ?? "internal", message: String(error.message ?? error) };
}
