// Makes `web/THIRD-PARTY-NOTICES`: the notices of the engine, and those of the other libraries that are in `nmdb.wasm`.

import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repository = fileURLToPath(new URL("../", import.meta.url));
const run = (program, ...rest) => execFileSync(program, rest, { cwd: repository, encoding: "utf8", maxBuffer: 1 << 28 });
const line = "-".repeat(80);

// The licenses of the crates are in their own directories.
const crates = JSON.parse(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "wasm32-wasip1")).packages;
const tree = run("cargo", "tree", "--locked", "-p", "nmdb-web", "-e", "normal,no-proc-macro", "--target", "wasm32-wasip1", "--prefix", "none", "-f", "{p}");
const used = new Set(tree.split("\n").map((text) => text.split(" ").slice(0, 2).join(" ")));
const parts = [];
for (const { name, version, license, source, manifest_path } of crates) {
  if (!source || !used.has(`${name} v${version}`)) continue;
  const folder = dirname(manifest_path);
  const files = readdirSync(folder).filter((file) => /^(licen[cs]e|notice|copying|copyright)/i.test(file));
  // If there is a choice, the text of MIT has the names of the authors. That of Apache 2.0 is in LICENSE.
  const chosen = files.some((file) => /mit/i.test(file)) ? files.filter((file) => !/apache|copying/i.test(file)) : files;
  if (chosen.length === 0) throw new Error(`${name} ${version} has no file with its license`);
  parts.push(`${line}\n${name} ${version} (${license})\n${line}\n\n${chosen.map((file) => readFileSync(join(folder, file), "utf8").trim()).join("\n\n")}\n`);
}

const mit = readFileSync(join(run("rustc", "--print", "sysroot").trim(), "share/doc/rust/licenses/MIT.txt"), "utf8");
const permission = mit.slice(mit.indexOf("Permission is hereby granted")).trim();
parts.push(`${line}
The standard library of Rust (MIT OR Apache-2.0) and wasi-libc with musl (MIT)
${line}

Copyright (c) The Rust Project Contributors
Copyright (c) 2005-2020 Rich Felker, et al.
Copyright (c) the wasi-libc authors

${permission}
`);

writeFileSync(
  join(repository, "web/THIRD-PARTY-NOTICES"),
  `${readFileSync(join(repository, "THIRD-PARTY-NOTICES"), "utf8").trim()}\n\nThese libraries are in nmdb.wasm, and were not changed.\n\n${parts.join("\n")}`,
);
