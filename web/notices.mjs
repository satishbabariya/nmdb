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
The standard library of Rust (MIT OR Apache-2.0) and wasi-libc with musl (MIT) and
cloudlibc (BSD-2-Clause)
${line}

Copyright (c) The Rust Project Contributors
Copyright (c) 2005-2020 Rich Felker, et al.
Copyright (c) the wasi-libc authors

${permission}

For cloudlibc:

Copyright (c) 2015-2017 Nuxi (https://nuxi.nl/) and contributors.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:
1. Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
SUCH DAMAGE.
`);

writeFileSync(
  join(repository, "web/THIRD-PARTY-NOTICES"),
  `${readFileSync(join(repository, "THIRD-PARTY-NOTICES"), "utf8").trim()}\n\nThese libraries are in nmdb.wasm, and were not changed.\n\n${parts.join("\n")}`,
);
