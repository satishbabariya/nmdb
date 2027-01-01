// What the module needs from a system: files, a clock and random numbers. It is the part of WASI (preview 1) that the engine uses.

const [BADF, EXIST, INVAL, IO, NOENT, NOSPC, NOSYS, XDEV] = [8, 20, 28, 29, 44, 51, 52, 75];
const DIRECTORY = 3;
const REGULAR_FILE = 4;
/** The folder `/`, after the three standard streams. */
const ROOT = 3;
const [CREATE, EXCLUSIVE, TRUNCATE] = [1, 4, 8];
const MAX_RANDOM = 65_536;

/** A file that is gone with the instance. It has the same methods as a `FileSystemSyncAccessHandle`. */
class MemoryFile {
  #bytes = new Uint8Array(0);
  #size = 0;

  getSize() {
    return this.#size;
  }

  truncate(size) {
    if (size > this.#bytes.length) {
      const bytes = new Uint8Array(Math.max(size, 2 * this.#bytes.length));
      bytes.set(this.#bytes.subarray(0, this.#size));
      this.#bytes = bytes;
    }
    if (size < this.#size) this.#bytes.fill(0, size, this.#size);
    this.#size = size;
  }

  read(to, { at }) {
    const part = this.#bytes.subarray(at, Math.min(at + to.length, this.#size));
    to.set(part);
    return part.length;
  }

  write(from, { at }) {
    if (at + from.length > this.#size) this.truncate(at + from.length);
    this.#bytes.set(from, at);
    return from.length;
  }

  flush() {}
}

/** An error number of WASI. */
class Errno extends Error {
  constructor(number) {
    super(`WASI error ${number}`);
    this.number = number;
  }
}

export class Wasi {
  /** @type {WebAssembly.Memory} */
  memory;
  /** The last error of a file, which says more than the number that the engine gets. */
  lastError;
  /** By the path without the first slash */
  #files = new Map();
  #open = new Map();
  #log = "";

  /** `files` has an object like a `FileSystemSyncAccessHandle` for each path. These stay where they are, and all other files are in memory. */
  constructor(files = {}) {
    for (const [path, handle] of Object.entries(files)) this.#files.set(path, { handle, id: this.#files.size + 1, isKept: true });
  }

  /** The functions for a module. One that it needs and this does not have returns an error. */
  imports(module) {
    const functions = {};
    for (const { module: from, name } of WebAssembly.Module.imports(module)) {
      functions[from] ??= {};
      functions[from][name] = this[name] ? (...args) => this.#call(name, args) : () => NOSYS;
    }
    return functions;
  }

  #call(name, args) {
    try {
      return this[name](...args) ?? 0;
    } catch (error) {
      if (error instanceof Errno) return error.number;
      if (error instanceof WebAssembly.RuntimeError) throw error;
      this.lastError = error;
      return error.name === "QuotaExceededError" ? NOSPC : IO;
    }
  }

  // The memory can have moved after each call.
  get #view() {
    return new DataView(this.memory.buffer);
  }

  #bytes(address, length) {
    return new Uint8Array(this.memory.buffer, address, length);
  }

  #path(address, length) {
    const path = new TextDecoder().decode(this.#bytes(address, length));
    return path.split("/").filter((part) => part && part !== ".").join("/");
  }

  #file(fd) {
    const open = this.#open.get(fd);
    if (!open) throw new Errno(BADF);
    return open;
  }

  /** Runs `run(part, position)` for each of the buffers, until one is not done as a whole. */
  #each(buffers, count, position, result, run) {
    let done = 0;
    for (let index = 0; index < count; index++) {
      const view = this.#view;
      const length = view.getUint32(buffers + 8 * index + 4, true);
      if (length === 0) continue;
      const size = run(this.#bytes(view.getUint32(buffers + 8 * index, true), length), position + done);
      done += size;
      if (size < length) break;
    }
    this.#view.setUint32(result, done, true);
    return done;
  }

  #stat(address, type, { id = 0, handle } = {}) {
    this.#bytes(address, 64).fill(0);
    const view = this.#view;
    view.setBigUint64(address, 1n, true);
    view.setBigUint64(address + 8, BigInt(id), true);
    view.setUint8(address + 16, type);
    view.setBigUint64(address + 24, 1n, true);
    view.setBigUint64(address + 32, BigInt(handle?.getSize() ?? 0), true);
  }

  args_sizes_get(count, size) {
    return this.environ_sizes_get(count, size);
  }

  args_get() {}

  environ_sizes_get(count, size) {
    this.#view.setUint32(count, 0, true);
    this.#view.setUint32(size, 0, true);
  }

  environ_get() {}

  clock_time_get(clock, _precision, result) {
    const milliseconds = clock === 0 ? Date.now() : performance.now();
    this.#view.setBigUint64(result, BigInt(Math.round(milliseconds * 1000)) * 1000n, true);
  }

  random_get(address, length) {
    for (let start = 0; start < length; start += MAX_RANDOM) {
      crypto.getRandomValues(this.#bytes(address + start, Math.min(length - start, MAX_RANDOM)));
    }
  }

  sched_yield() {}

  /** A worker cannot sleep everywhere, so the time is over at once. */
  poll_oneoff(subscriptions, events, count, result) {
    for (let index = 0; index < count; index++) {
      const view = this.#view;
      this.#bytes(events + 32 * index, 32).fill(0);
      view.setBigUint64(events + 32 * index, view.getBigUint64(subscriptions + 48 * index, true), true);
      view.setUint8(events + 32 * index + 10, view.getUint8(subscriptions + 48 * index + 8));
    }
    this.#view.setUint32(result, count, true);
  }

  proc_exit(code) {
    throw new WebAssembly.RuntimeError(`The program ended with the code ${code}`);
  }

  fd_prestat_get(fd, result) {
    if (fd !== ROOT) return BADF;
    this.#view.setUint32(result, 0, true);
    this.#view.setUint32(result + 4, 1, true);
  }

  fd_prestat_dir_name(fd, address) {
    if (fd !== ROOT) return BADF;
    this.#bytes(address, 1)[0] = "/".charCodeAt(0);
  }

  path_open(_fd, _lookup, address, length, how, _rights, _inherited, _flags, result) {
    const path = this.#path(address, length);
    let file = this.#files.get(path);
    if (file && how & EXCLUSIVE) return EXIST;
    if (!file) {
      if (!(how & CREATE)) return NOENT;
      file = { handle: new MemoryFile(), id: this.#files.size + 1000 + this.#open.size };
      this.#files.set(path, file);
    }
    if (how & TRUNCATE) file.handle.truncate(0);
    let fd = ROOT + 1;
    while (this.#open.has(fd)) fd++;
    this.#open.set(fd, { file, position: 0 });
    this.#view.setUint32(result, fd, true);
  }

  path_filestat_get(_fd, _flags, address, length, result) {
    const path = this.#path(address, length);
    if (path === "") return this.#stat(result, DIRECTORY);
    const file = this.#files.get(path);
    if (!file) return NOENT;
    this.#stat(result, REGULAR_FILE, file);
  }

  path_create_directory() {}

  path_readlink() {
    return INVAL;
  }

  path_unlink_file(_fd, address, length) {
    const path = this.#path(address, length);
    const file = this.#files.get(path);
    if (!file) return NOENT;
    if (file.isKept) return XDEV;
    this.#files.delete(path);
  }

  path_rename(_fd, address, length, _toFd, toAddress, toLength) {
    const [from, to] = [this.#path(address, length), this.#path(toAddress, toLength)];
    const file = this.#files.get(from);
    if (!file) return NOENT;
    if (file.isKept || this.#files.get(to)?.isKept) return XDEV;
    this.#files.delete(from);
    this.#files.set(to, file);
  }

  fd_close(fd) {
    this.#file(fd);
    this.#open.delete(fd);
  }

  fd_fdstat_get(fd, result) {
    if (fd > ROOT) this.#file(fd);
    this.#bytes(result, 24).fill(0);
    this.#view.setUint8(result, fd === ROOT ? DIRECTORY : fd < ROOT ? 2 : REGULAR_FILE);
    this.#view.setBigUint64(result + 8, 0xffff_ffffn, true);
    this.#view.setBigUint64(result + 16, 0xffff_ffffn, true);
  }

  fd_filestat_get(fd, result) {
    if (fd === ROOT) return this.#stat(result, DIRECTORY);
    this.#stat(result, REGULAR_FILE, this.#file(fd).file);
  }

  fd_filestat_set_size(fd, size) {
    this.#file(fd).file.handle.truncate(Number(size));
  }

  fd_sync(fd) {
    this.#file(fd).file.handle.flush();
  }

  fd_datasync(fd) {
    this.fd_sync(fd);
  }

  fd_seek(fd, offset, from, result) {
    const open = this.#file(fd);
    const start = [0, open.position, open.file.handle.getSize()][from];
    open.position = start + Number(offset);
    this.#view.setBigUint64(result, BigInt(open.position), true);
  }

  fd_pread(fd, buffers, count, position, result) {
    const { handle } = this.#file(fd).file;
    this.#each(buffers, count, Number(position), result, (part, at) => handle.read(part, { at }));
  }

  fd_pwrite(fd, buffers, count, position, result) {
    const { handle } = this.#file(fd).file;
    this.#each(buffers, count, Number(position), result, (part, at) => handle.write(part, { at }));
  }

  fd_read(fd, buffers, count, result) {
    const open = this.#file(fd);
    open.position += this.#each(buffers, count, open.position, result, (part, at) => open.file.handle.read(part, { at }));
  }

  fd_write(fd, buffers, count, result) {
    if (fd < ROOT) {
      this.#each(buffers, count, 0, result, (part) => {
        this.#log += new TextDecoder().decode(part);
        return part.length;
      });
      const lines = this.#log.split("\n");
      this.#log = lines.pop();
      if (lines.length > 0) console.error(lines.join("\n"));
      return;
    }
    const open = this.#file(fd);
    open.position += this.#each(buffers, count, open.position, result, (part, at) => open.file.handle.write(part, { at }));
  }
}
