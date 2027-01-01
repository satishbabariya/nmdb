// The module with an open database.

import { NmdbError } from "./errors.js";
import { Wasi } from "./wasi.js";

/** The name does not matter: an instance has one database. */
const FILE = "database.nmdb";

export class Engine {
  #wasi;
  #functions;
  #onLive;
  /** Why it cannot be used any more. Nothing says what is right in the memory then, but the file is as after the last change. */
  failure = null;

  constructor(wasi, functions, onLive) {
    this.#wasi = wasi;
    this.#functions = functions;
    this.#onLive = onLive;
  }

  /**
   * Opens the database in `handle`, a `FileSystemSyncAccessHandle`, or one in memory if that is `null`. `onLive` gets an array with
   * `{ id, answer }` or `{ id, error }` when answers changed.
   */
  static async open({ module, handle, schema, onLive }) {
    const wasi = new Wasi(handle ? { [FILE]: handle } : {});
    const { exports } = await WebAssembly.instantiate(module, wasi.imports(module));
    wasi.memory = exports.memory;
    exports._initialize();
    const engine = new Engine(wasi, exports, onLive);
    engine.call({ open: { path: `/${FILE}`, inMemory: !handle, schema } });
    return engine;
  }

  /** The answer to a request, which `crates/nmdb-web/src/lib.rs` describes. */
  call(request) {
    if (this.failure) throw this.failure;
    let result;
    try {
      result = this.#call(new TextEncoder().encode(JSON.stringify(request)));
    } catch (error) {
      result = { panic: String(error) };
    }
    if (result.panic !== undefined) {
      this.failure = new NmdbError("internal", `The database has a problem: ${result.panic}`);
      throw this.failure;
    }
    // The program that asked gets its answer first.
    if (result.live) queueMicrotask(() => this.#onLive(result.live));
    if (!result.error) return result.answer;
    const { kind, message } = result.error;
    const cause = this.#wasi.lastError;
    this.#wasi.lastError = undefined;
    if (cause?.name === "QuotaExceededError") throw new NmdbError("noSpace", "The browser gives the database no more space");
    throw new NmdbError(kind, kind === "internal" && cause ? `${message} (${cause})` : message);
  }

  #call(request) {
    const { memory, nmdb_request, nmdb_call, nmdb_answer_length } = this.#functions;
    const start = nmdb_request(request.length) >>> 0;
    new Uint8Array(memory.buffer, start, request.length).set(request);
    const answer = nmdb_call() >>> 0;
    return JSON.parse(new TextDecoder().decode(new Uint8Array(memory.buffer, answer, nmdb_answer_length())));
  }

  close() {
    if (!this.failure) this.call("close");
  }
}
