// Has the database of a page, in a worker of its own.
//
// Only one worker of all tabs can have the file open: the leader, which is the one with the lock of the database. The others send it their
// requests over a channel. A tab that nobody sees gives the lock away, because a browser can stop it at any time.

import { Engine } from "./engine.js";
import { NmdbError, toPlain } from "./errors.js";

const FOLDER = "nmdb";
/** How long a hidden tab keeps the file after the last request */
const IDLE = 1000;

const fileName = (name) => `${encodeURIComponent(name)}.nmdb`;
const lockName = (name) => `nmdb:${name}`;
/** Each tab with the database shares it, also a hidden one that does not have the file. */
const openLock = (name) => `nmdb-open:${name}`;
const memberLock = (member) => `nmdb-member:${member}`;

async function folder() {
  try {
    const root = await navigator.storage.getDirectory();
    return await root.getDirectoryHandle(FOLDER, { create: true });
  } catch (error) {
    throw new NmdbError("unavailable", `The browser has no place for files, which can be because the window is private (${error.message})`);
  }
}

async function openFile(name) {
  const file = await (await folder()).getFileHandle(fileName(name), { create: true });
  if (!file.createSyncAccessHandle) throw new NmdbError("unavailable", "This browser is too old: it has no createSyncAccessHandle");
  // The last tab can have given the lock away a moment before its file is free.
  for (let wait = 5; ; wait *= 2) {
    try {
      return await file.createSyncAccessHandle();
    } catch (error) {
      if (error.name !== "NoModificationAllowedError" || wait > 1000) throw error;
      await new Promise((resolve) => setTimeout(resolve, wait));
    }
  }
}

let module;
function loadModule() {
  module ??= (async () => {
    const response = await fetch(new URL("../nmdb.wasm", import.meta.url));
    if (!response.ok) throw new Error(`nmdb.wasm: ${response.status} ${response.statusText}`);
    return WebAssembly.compile(await response.arrayBuffer());
  })();
  module.catch(() => (module = undefined));
  return module;
}

class Member {
  #id = crypto.randomUUID();
  #name;
  #schema;
  /** The same for all tabs with these classes, in whatever order they are */
  #comparable;
  #version;
  #inMemory;
  #isVisible;
  #channel;
  /** What the page asked for and has no answer yet: `{ request, sentTo }` by number */
  #requests = new Map();
  /** The live queries of the page, by number */
  #lives = new Map();
  /** The member that answers. `null` if this does not know one. */
  #leader = null;
  /** All that led and are still there */
  #leaders = new Set();
  /** Ends the wait for the lock */
  #waiting = null;
  /** After this, nothing works any more. */
  #end = null;
  /** Gives back the lock that says that this tab has the database open, and waits until that is done. */
  #giveBack = async () => {};
  #closed;

  // Only for the leader
  #engine = null;
  #file = null;
  #release = null;
  #leading;
  #idle;
  /** The live queries of all members: `{ member, id }` by the number in the engine */
  #watched = new Map();
  #nextNumber = 1;
  #news = [];
  #members = new Set();

  constructor({ name, schema, inMemory, isVisible }) {
    [this.#name, this.#inMemory, this.#isVisible] = [name, inMemory, isVisible];
    this.#schema = JSON.stringify(schema);
    this.#comparable = JSON.stringify(schema, sorted);
    this.#version = schema.version ?? 0;
  }

  async start() {
    if (this.#inMemory) return;
    // The others see that this one is gone when they get its lock.
    await new Promise((resolve) => {
      navigator.locks.request(memberLock(this.#id), () => {
        resolve();
        return new Promise(() => {});
      });
    });
    await new Promise((resolve, reject) => {
      const done = navigator.locks.request(openLock(this.#name), { mode: "shared" }, () => {
        resolve();
        return new Promise((release) => {
          this.#giveBack = () => {
            release();
            return done;
          };
        });
      });
      done.catch(reject);
    });
    this.#channel = new BroadcastChannel(lockName(this.#name));
    this.#channel.onmessage = ({ data }) => this.#receive(data);
    this.#channel.postMessage({ whoLeads: true });
  }

  // What the page wants

  request(id, request) {
    if (this.#end) return postMessage({ id, error: toPlain(this.#end) });
    this.#requests.set(id, { request, sentTo: null });
    this.#send(id);
  }

  watch(id, query) {
    if (this.#end) return postMessage({ live: [{ id, error: toPlain(this.#end) }] });
    this.#lives.set(id, query);
    if (this.#leader) this.#tell({ watch: [[id, query]] });
    else this.#lead();
  }

  forget(id) {
    this.#lives.delete(id);
    this.#tell({ forget: id });
  }

  setVisible(isVisible) {
    this.#isVisible = isVisible;
    if (this.#inMemory) return;
    if (isVisible) this.#lead();
    else if (this.#requests.size === 0) {
      this.#waiting?.abort();
      this.#release?.();
    }
  }

  async close() {
    this.#stop(new NmdbError("closed", "The database is closed"));
    await this.#closed;
  }

  /** Ends everything with this error. */
  #stop(error) {
    this.#end = error;
    this.#fail(error);
    this.#waiting?.abort();
    this.#release?.();
    this.#closed = Promise.resolve(this.#leading).then(() => this.#giveBack());
  }

  #fail(error) {
    for (const id of this.#requests.keys()) postMessage({ id, error: toPlain(error) });
    this.#requests.clear();
    const live = [...this.#lives.keys()].map((id) => ({ id, error: toPlain(error) }));
    this.#lives.clear();
    if (live.length > 0) postMessage({ live });
  }

  // Requests go to the leader, which can be this one

  #send(id) {
    const entry = this.#requests.get(id);
    if (!entry || !this.#leader) return this.#lead();
    entry.sentTo = this.#leader;
    this.#tell({ id, request: entry.request });
  }

  #tell(message) {
    if (this.#leader === this.#id) this.#serve(this.#id, message);
    else if (this.#leader) this.#channel.postMessage({ to: this.#leader, from: this.#id, ...message });
  }

  #follow(leader) {
    if (this.#leader === leader) return;
    this.#leader = leader;
    if (leader !== this.#id && !this.#leaders.has(leader)) {
      this.#leaders.add(leader);
      navigator.locks.request(memberLock(leader), () => this.#lose(leader));
    }
    for (const [id, { request, sentTo }] of this.#requests) {
      // A change must not be made twice. The old leader still says if it made this one, or is gone.
      if (!sentTo || !request.write) this.#send(id);
    }
    // All at once, so that their answers are of one version.
    if (this.#lives.size > 0) this.#tell({ watch: [...this.#lives] });
  }

  /** A leader is gone, and answers nothing more. */
  #lose(leader) {
    this.#leaders.delete(leader);
    if (this.#leader === leader) this.#leader = null;
    for (const [id, entry] of this.#requests) {
      if (entry.sentTo !== leader) continue;
      if (entry.request.write) {
        const error = new NmdbError("interrupted", "The tab with the database was closed. It can have made the changes, or not");
        this.#answer({ id, error: toPlain(error) });
      } else this.#send(id);
    }
  }

  #answer({ id, ...answer }) {
    if (this.#requests.delete(id)) postMessage({ id, ...answer });
  }

  #deliver(answers) {
    const live = answers.filter(({ id }) => this.#lives.has(id));
    for (const { id, error } of live) if (error) this.#lives.delete(id);
    if (live.length > 0) postMessage({ live });
  }

  // Between the members

  #receive(message) {
    if (this.#end || (message.to && message.to !== this.#id)) return;
    if (message.whoLeads) {
      if (this.#engine) this.#announce();
    } else if (message.leader) this.#meet(message);
    else if (message.gone) {
      if (this.#leader === message.gone) this.#leader = null;
      if (this.#requests.size > 0) this.#lead();
    } else if (message.retire) {
      if (message.retire > this.#version) this.#stop(outdated());
    } else if (message.from) {
      if (this.#engine) this.#serve(message.from, message);
      else if (message.request) this.#channel.postMessage({ to: message.from, refused: message.id, by: this.#id });
    } else if (message.refused !== undefined) {
      const entry = this.#requests.get(message.refused);
      if (entry?.sentTo !== message.by) return;
      entry.sentTo = null;
      if (this.#leader === message.by) this.#leader = null;
      this.#send(message.refused);
    } else if (message.live) this.#deliver(message.live);
    else this.#answer(message);
  }

  /** There is a leader. All tabs must have the same classes. */
  #meet({ leader, version, schema }) {
    if (schema === this.#comparable) this.#follow(leader);
    else if (version < this.#version) this.#channel.postMessage({ to: leader, retire: this.#version });
    else if (version > this.#version) this.#stop(outdated());
    else this.#stop(new NmdbError("otherClasses", "Another tab has the database open with other classes, but with the same version"));
  }

  #announce() {
    this.#channel?.postMessage({ leader: this.#id, version: this.#version, schema: this.#comparable });
  }

  // The leader

  /** Waits for the lock if this tab needs the database. */
  #lead() {
    const isNeeded = this.#isVisible || this.#inMemory || this.#requests.size > 0;
    if (!isNeeded || this.#end || this.#waiting || this.#release) return;
    const waiting = (this.#waiting = new AbortController());
    const lead = async () => {
      this.#waiting = null;
      if (this.#end) return;
      const released = new Promise((resolve) => (this.#release = resolve));
      try {
        await this.#openEngine();
        if (!this.#end) {
          this.#announce();
          this.#follow(this.#id);
          this.#expectIdle();
          await released;
        }
      } catch (error) {
        this.#fail(error);
      } finally {
        this.#closeEngine();
      }
    };
    const done = this.#inMemory ? lead() : navigator.locks.request(lockName(this.#name), { signal: waiting.signal }, lead);
    this.#leading = done
      .catch((error) => {
        if (this.#waiting === waiting) this.#waiting = null;
        if (error.name !== "AbortError") this.#fail(error);
      })
      .then(() => {
        // There can be new requests since. After a failure there are none, so this does not try for ever.
        if (this.#requests.size > 0 || this.#lives.size > 0) this.#lead();
      });
  }

  async #openEngine() {
    const compiled = await loadModule();
    if (!this.#inMemory) this.#file = await openFile(this.#name);
    const onLive = (answers) => this.#collect(answers);
    this.#engine = await Engine.open({ module: compiled, handle: this.#file, schema: this.#schema, onLive });
  }

  #closeEngine() {
    clearTimeout(this.#idle);
    const engine = this.#engine;
    [this.#engine, this.#release] = [null, null];
    if (this.#leader === this.#id) this.#leader = null;
    this.#watched.clear();
    this.#members.clear();
    try {
      engine?.close();
    } catch (error) {
      console.error(error);
    }
    this.#file?.close();
    this.#file = null;
    this.#channel?.postMessage({ gone: this.#id });
  }

  #expectIdle() {
    clearTimeout(this.#idle);
    if (this.#inMemory || this.#isVisible) return;
    this.#idle = setTimeout(() => {
      if (!this.#isVisible) this.#release?.();
    }, IDLE);
  }

  /** Does what a member asks for. */
  #serve(member, message) {
    this.#expectIdle();
    this.#notice(member);
    if (message.watch) for (const [id, query] of message.watch) this.#serveWatch(member, id, query);
    else if (message.forget !== undefined) this.#forget((its) => its.member === member && its.id === message.forget);
    else {
      let answer;
      try {
        answer = { id: message.id, answer: this.#run(message.request) };
      } catch (error) {
        answer = { id: message.id, error: toPlain(error) };
      }
      if (member === this.#id) this.#answer(answer);
      else this.#channel.postMessage({ to: member, ...answer });
    }
    // The next one opens the file again, and all members send their live queries again.
    if (!this.#engine?.failure) return;
    if (this.#inMemory) this.#stop(this.#engine.failure);
    else this.#release();
  }

  #run(request) {
    if (request === "open") return null;
    if (request !== "export") return this.#engine.call(request);
    if (!this.#file) throw new NmdbError("notAllowed", "A database in memory has no file");
    const bytes = new Uint8Array(this.#file.getSize());
    // A read that fails can give fewer bytes, without an error.
    for (let at = 0; at < bytes.length; ) {
      const count = this.#file.read(bytes.subarray(at), { at });
      if (count === 0) throw new NmdbError("io", "The browser could not read the whole file");
      at += count;
    }
    return bytes;
  }

  #serveWatch(member, id, query) {
    this.#forget((its) => its.member === member && its.id === id);
    const number = this.#nextNumber++;
    this.#watched.set(number, { member, id });
    try {
      this.#engine.call({ watch: { id: number, query } });
    } catch (error) {
      this.#collect([{ id: number, error: toPlain(error) }]);
    }
  }

  #forget(isOne) {
    for (const [number, its] of this.#watched) {
      if (!isOne(its)) continue;
      this.#watched.delete(number);
      if (this.#engine && !this.#engine.failure) this.#engine.call({ forget: number });
    }
  }

  /** Waits for the answers to the other queries that the same message brought. */
  #collect(answers) {
    if (this.#news.length === 0) queueMicrotask(() => this.#sendLive());
    this.#news.push(...answers);
  }

  /** Sends each member its new answers together, because they are of one version. */
  #sendLive() {
    const answers = this.#news;
    this.#news = [];
    const byMember = new Map();
    for (const { id: number, ...answer } of answers) {
      const its = this.#watched.get(number);
      if (!its) continue;
      if (!byMember.has(its.member)) byMember.set(its.member, []);
      byMember.get(its.member).push({ id: its.id, ...answer });
      if (answer.error) this.#forget((other) => other === its);
    }
    for (const [member, live] of byMember) {
      if (member === this.#id) this.#deliver(live);
      else this.#channel.postMessage({ to: member, live });
    }
  }

  /** Forgets the live queries of a member when it is gone. */
  #notice(member) {
    if (member === this.#id || this.#members.has(member)) return;
    this.#members.add(member);
    navigator.locks.request(memberLock(member), () => {
      this.#members.delete(member);
      this.#forget((its) => its.member === member);
    });
  }
}

const outdated = () => new NmdbError("outdated", "Another tab has a newer version of the app. Load this page again");

/** For `JSON.stringify`: the keys of each object in the order of the alphabet */
const sorted = (_, value) =>
  value && typeof value === "object" && !Array.isArray(value) ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1))) : value;

/** Runs `body` with a database that no tab has open. One that opens it waits until this is done. */
function alone(name, body) {
  return navigator.locks.request(openLock(name), { ifAvailable: true }, async (lock) => {
    if (!lock) throw new NmdbError("inUse", "The database is open");
    return body(await folder());
  });
}

const tasks = {
  async open(options) {
    if (!options.inMemory && !navigator.locks) throw new NmdbError("unavailable", "The page needs HTTPS, or the address localhost");
    member = new Member(options);
    await member.start();
  },

  delete: ({ name }) =>
    alone(name, async (files) => {
      await files.removeEntry(fileName(name)).catch((error) => {
        if (error.name !== "NotFoundError") throw error;
      });
    }),

  import: ({ name, bytes }) =>
    alone(name, async (files) => {
      const isThere = await files.getFileHandle(fileName(name)).then((file) => file.getFile()).then(({ size }) => size > 0, () => false);
      if (isThere) throw new NmdbError("alreadyThere", "There is a database with this name already");
      const file = await openFile(name);
      try {
        file.truncate(0);
        if (file.write(bytes, { at: 0 }) !== bytes.length) throw new NmdbError("noSpace", "The browser has no space for the database");
        file.flush();
      } catch (error) {
        file.truncate(0);
        throw error.name === "QuotaExceededError" ? new NmdbError("noSpace", "The browser has no space for the database") : error;
      } finally {
        file.close();
      }
    }),
};

let member;

onmessage = async ({ data }) => {
  if (data.task || data.close) {
    try {
      await (data.close ? member.close() : tasks[data.task](data));
      postMessage({ id: data.id, answer: null });
    } catch (error) {
      postMessage({ id: data.id, error: toPlain(error) });
    }
  } else if (data.request) member.request(data.id, data.request);
  else if (data.watch !== undefined) member.watch(data.watch, data.query);
  else if (data.forget !== undefined) member.forget(data.forget);
  else member.setVisible(data.isVisible);
};
