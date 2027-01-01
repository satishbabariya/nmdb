// A client for nmdb-server, for browsers and for Node.js.
//
//   const db = new Nmdb({ database: "ada", token });
//   await db.write({ insert: "Note", value: { id: crypto.randomUUID(), title: "Milk", created: new Date() } });
//   const { rows } = await db.read({ from: "Note", where: "title CONTAINS $0", arguments: ["ilk"], sort: ["-created"] });
//   const stop = db.live({ from: "Note" }, ({ rows }) => draw(rows));

export class NmdbError extends Error {
  constructor(status, { kind, message }) {
    super(message);
    this.name = "NmdbError";
    this.status = status;
    this.kind = kind;
  }
}

/** The function of the program failed, and not the connection. */
class CallbackError extends Error {
  constructor(cause) {
    super("onAnswer failed", { cause });
  }
}

export class Nmdb {
  #url;
  #token;

  constructor({ url = "", database, token }) {
    this.#url = `${url}/v1/databases/${encodeURIComponent(database)}`;
    this.#token = token;
  }

  /** The answer to one query. */
  async read(query) {
    return (await this.#send("read", forServer(query))).json();
  }

  /** Makes all changes, or none. */
  async write(...changes) {
    return (await (await this.#send("write", { changes })).json()).results;
  }

  /**
   * Calls `onAnswer` with the answer, and again each time that it is another one. For an array of queries, it gets an array of answers.
   * It connects again if the connection is lost. If a new try cannot help, or `onAnswer` throws, it calls `onError` and ends. Returns a function that ends it.
   */
  live(queries, onAnswer, onError = console.error) {
    const isOne = !Array.isArray(queries);
    const body = { queries: [queries].flat().map(forServer) };
    const controller = new AbortController();
    this.#follow(body, controller.signal, (answers) => onAnswer(isOne ? answers[0] : [...answers])).catch((error) => {
      if (!controller.signal.aborted) onError(error);
    });
    return () => controller.abort();
  }

  async #follow(body, signal, onAnswers) {
    for (let wait = 500; ; wait = Math.min(wait * 2, 30_000)) {
      try {
        const answers = [];
        let missing = body.queries.length;
        const response = await this.#send("live", body, signal);
        for await (const { event, data } of events(response.body)) {
          if (event === "error") throw new NmdbError(["internal", "busy"].includes(data.error.kind) ? 500 : 400, data.error);
          if (!(data.query in answers)) missing--;
          answers[data.query] = data.answer;
          wait = 500;
          if (missing > 0 || signal.aborted) continue;
          try {
            onAnswers(answers);
          } catch (error) {
            throw new CallbackError(error);
          }
        }
      } catch (error) {
        if (error instanceof CallbackError) throw error.cause;
        const canTryAgain = !(error instanceof NmdbError) || error.status >= 500 || error.status === 429;
        if (signal.aborted || !canTryAgain) throw error;
      }
      // Not all clients at the same moment, when the server is back.
      await new Promise((resolve) => setTimeout(resolve, wait * (0.5 + Math.random() / 2)));
      signal.throwIfAborted();
    }
  }

  async #send(what, body, signal) {
    const response = await fetch(`${this.#url}/${what}`, {
      method: "POST",
      headers: { authorization: `Bearer ${this.#token}`, "content-type": "application/json" },
      body: JSON.stringify(body, bytesAsBase64),
      signal,
    });
    if (response.ok) return response;
    const answer = await response.json().catch(() => null);
    throw new NmdbError(response.status, answer?.error ?? { kind: "unknown", message: response.statusText });
  }
}

/** The server knows the types of properties, but not those of arguments. */
function forServer(query) {
  if (!query.arguments) return query;
  const typed = (value) => (value instanceof Date ? { date: value } : value instanceof Uint8Array ? { binary: value } : value);
  return { ...query, arguments: query.arguments.map(typed) };
}

function bytesAsBase64(_, value) {
  if (!(value instanceof Uint8Array)) return value;
  let text = "";
  for (let start = 0; start < value.length; start += 0x8000) text += String.fromCharCode(...value.subarray(start, start + 0x8000));
  return btoa(text);
}

/** The server-sent events of a response. */
async function* events(stream) {
  const reader = stream.pipeThrough(new TextDecoderStream()).getReader();
  try {
    let text = "";
    for (;;) {
      // The server sends something every 15 seconds. Without that, the connection is gone, which nobody else would say.
      const timer = setTimeout(() => reader.cancel().catch(() => {}), 45_000);
      const { done, value } = await reader.read().finally(() => clearTimeout(timer));
      if (done) return;
      // Only the new part can have the end of an event, but the end can be one character before it.
      const from = Math.max(text.length - 1, 0);
      text += value;
      let start = 0;
      for (let end = text.indexOf("\n\n", from); end >= 0; end = text.indexOf("\n\n", start)) {
        const lines = text.slice(start, end).split("\n");
        const get = (name) => lines.find((line) => line.startsWith(`${name}: `))?.slice(name.length + 2);
        if (get("data")) yield { event: get("event"), data: JSON.parse(get("data")) };
        start = end + 2;
      }
      text = text.slice(start);
    }
  } finally {
    reader.cancel().catch(() => {});
  }
}
