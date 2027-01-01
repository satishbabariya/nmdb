// Runs a program that was compiled for WASI: `node run-wasi.mjs <program.wasm> <arguments>`. `cargo.sh` uses it for tests. It needs Node.js 24:
// version 22 can crash while a program writes some megabytes.
import { readFileSync } from "node:fs";
import { dirname } from "node:path";
import { WASI } from "node:wasi";

const [, , program, ...args] = process.argv;
const folders = { "/tmp": "/tmp", ".": "." };
for (const arg of args.filter((arg) => arg.startsWith("/"))) folders[dirname(arg)] = dirname(arg);

const wasi = new WASI({ version: "preview1", args: [program, ...args], env: process.env, preopens: folders, returnOnExit: true });
const { instance } = await WebAssembly.instantiate(readFileSync(program), wasi.getImportObject());
process.exitCode = wasi.start(instance);
