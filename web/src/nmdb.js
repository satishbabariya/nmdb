// nmdb for web browsers: a database in the storage of the browser, which all tabs of a site share.
//
//   const db = await openDatabase("notes", { version: 1, classes: { … } });
//   await db.write({ insert: "Note", value: { id: crypto.randomUUID(), title: "Milk", created: new Date() } });
//   const { rows } = await db.read({ from: "Note", where: "title CONTAINS $0", arguments: ["ilk"], sort: ["-created"] });
//   const stop = db.live({ from: "Note" }, ({ rows }) => draw(rows));

import { NmdbError } from "./errors.js";

export { NmdbError };

/**
 * Opens the database with this name, or makes it. `schema` has the classes, as in the README. With `inMemory`, the database is only for this
 * page, and gone with it.
 */
export async function openDatabase(name, schema, { inMemory = false } = {}) {
  const connection = new Connection();
  try {
    await connection.ask({ task: "open", name, schema, inMemory, isVisible: !globalThis.document?.hidden });
    connection.watchVisible();
    await connection.ask({ request: "open" });
  } catch (error) {
    connection.end(error);
    throw error;
  }
  return new Database(connection);
}

/** Deletes a database that no tab has open. */
export function deleteDatabase(name) {
  return once({ task: "delete", name });
}

/** Makes a database of the bytes of a file, such as one from `db.export()`. There must be none with this name. */
export function importDatabase(name, bytes) {
  return once({ task: "import", name, bytes });
}

async function once(task) {
  const connection = new Connection();
  try {
    await connection.ask(task);
  } finally {
    connection.end(new NmdbError("closed", "The worker ended"));
  }
}

class Database {
  #connection;

  constructor(connection) {
    this.#connection = connection;
  }

  /** The answer to one query. */
  read(query) {
    return this.#connection.ask({ request: { read: toJson(withTypes(query)) } });
  }

  /** Makes all changes, or none. */
  write(...changes) {
    return this.#connection.ask({ request: { write: { changes: toJson(changes.map(withTypes)) } } });
  }

  /**
   * Calls `onAnswer` with the answer, and again each time that it can be another one, also by another tab. For an array of queries, it gets
   * an array of answers, which are all of the same moment. After an error, or if `onAnswer` throws, it calls `onError` and ends. Returns a function that ends it.
   */
  live(queries, onAnswer, onError = console.error) {
    const isOne = !Array.isArray(queries);
    return this.#connection.follow([queries].flat().map((query) => toJson(withTypes(query))), (answers) => onAnswer(isOne ? answers[0] : answers), onError);
  }

  /** The bytes of the file, for a backup or for `importDatabase`. nmdb on computers and phones can open them too. */
  export() {
    return this.#connection.ask({ request: "export" });
  }

  async close() {
    await this.#connection.ask({ close: true }).catch(() => {});
    this.#connection.end(new NmdbError("closed", "The database is closed"));
  }
}

/** The worker of a database. */
class Connection {
  #worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
  #nextId = 1;
  #requests = new Map();
  /** By the number of each query: what follows it, and its index there */
  #lives = new Map();
  #ended = null;

  #tellVisible = () => this.#worker.postMessage({ isVisible: !document.hidden });

  constructor() {
    this.#worker.onmessage = ({ data }) => this.#receive(data);
    this.#worker.onerror = (event) => {
      event.preventDefault?.();
      this.end(new NmdbError("internal", `The worker of the database failed: ${event.message ?? "it could not be loaded"}`));
    };
  }

  /** Tells the worker from now on if somebody sees the page. A worker that is not for a page does not need that. */
  watchVisible() {
    if (!globalThis.document) return;
    document.addEventListener("visibilitychange", this.#tellVisible);
    this.#tellVisible();
  }

  ask(message) {
    return new Promise((resolve, reject) => {
      if (this.#ended) return reject(this.#ended);
      const id = this.#nextId++;
      this.#worker.postMessage({ id, ...message });
      this.#requests.set(id, { resolve, reject });
    });
  }

  follow(queries, onAnswers, onError) {
    const live = { ids: [], answers: [], missing: queries.length, onAnswers, onError };
    if (this.#ended) {
      queueMicrotask(() => onError(this.#ended));
      return () => {};
    }
    if (queries.length === 0) {
      let isStopped = false;
      queueMicrotask(() => {
        try {
          if (!isStopped) onAnswers([]);
        } catch (error) {
          onError(error);
        }
      });
      return () => (isStopped = true);
    }
    for (const [index, query] of queries.entries()) {
      const id = this.#nextId++;
      live.ids.push(id);
      this.#lives.set(id, { live, index });
      this.#worker.postMessage({ watch: id, query });
    }
    return () => this.#forget(live);
  }

  #forget({ ids }) {
    for (const id of ids) if (this.#lives.delete(id) && !this.#ended) this.#worker.postMessage({ forget: id });
  }

  #receive({ id, answer, error, live }) {
    if (live) return this.#deliver(live);
    const request = this.#requests.get(id);
    this.#requests.delete(id);
    if (error) request?.reject(toError(error));
    else request?.resolve(answer);
  }

  #deliver(answers) {
    const changed = new Set();
    for (const { id, answer, error } of answers) {
      const its = this.#lives.get(id);
      if (!its) continue;
      const { live, index } = its;
      if (error) {
        this.#forget(live);
        changed.delete(live);
        live.onError(toError(error));
        continue;
      }
      if (!(index in live.answers)) live.missing--;
      live.answers[index] = answer;
      changed.add(live);
    }
    for (const live of changed) {
      if (live.missing > 0 || !this.#lives.has(live.ids[0])) continue;
      try {
        live.onAnswers([...live.answers]);
      } catch (error) {
        this.#forget(live);
        live.onError(error);
      }
    }
  }

  end(error) {
    if (this.#ended) return;
    this.#ended = error;
    globalThis.document?.removeEventListener("visibilitychange", this.#tellVisible);
    this.#worker.terminate();
    for (const { reject } of this.#requests.values()) reject(error);
    this.#requests.clear();
    const lives = new Set([...this.#lives.values()].map(({ live }) => live));
    this.#lives.clear();
    for (const live of lives) live.onError(error);
  }
}

const toError = ({ kind, message }) => new NmdbError(kind, message);

/** The engine knows the types of properties, but not those of arguments. */
function withTypes(query) {
  if (!query?.arguments) return query;
  const typed = (value) => (value instanceof Date ? { date: value } : value instanceof Uint8Array ? { binary: value } : value);
  return { ...query, arguments: query.arguments.map(typed) };
}

/** A copy with dates and bytes as texts. */
function toJson(value) {
  return JSON.parse(JSON.stringify(value, bytesAsBase64));
}

function bytesAsBase64(_, value) {
  if (!(value instanceof Uint8Array)) return value;
  let text = "";
  for (let start = 0; start < value.length; start += 0x8000) text += String.fromCharCode(...value.subarray(start, start + 0x8000));
  return btoa(text);
}
