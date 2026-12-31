// Run by server.rs, with the address and a token.
import assert from "node:assert/strict";
import { once } from "node:events";
import { Nmdb, NmdbError } from "./nmdb.mjs";

const [url, token] = process.argv.slice(2);
const db = new Nmdb({ url, database: "ada", token });

/** Collects what a live query gets. */
function collect() {
  const answers = [];
  let wake = () => {};
  return {
    add: (answer) => (answers.push(answer), wake()),
    async until(condition) {
      while (!answers.some(condition)) await new Promise((resolve) => (wake = resolve));
      return answers.find(condition);
    },
  };
}

const created = new Date("2027-01-31T12:00:00.250Z");
const data = Uint8Array.from({ length: 100_000 }, (_, index) => index);
assert.deepEqual(await db.write({ insert: "Note", value: { id: 1, title: "Größe", created, data } }), [{ new: true }]);
const { rows } = await db.read({ from: "Note", where: "created == $0 AND data == $1", arguments: [created, data] });
assert.equal(new Date(rows[0].created).getTime(), created.getTime());
assert.equal(rows[0].data, Buffer.from(data).toString("base64"));

await assert.rejects(db.write({ insert: "Note", value: { id: 1, title: "" } }), (error) => {
  return error instanceof NmdbError && error.status === 409 && error.kind === "duplicateKey" && error.message.startsWith("changes[0]: ");
});

const one = collect();
const two = collect();
const stop = db.live({ from: "Note", count: true }, one.add);
db.live([{ from: "Note", sort: ["id"] }, { from: "Note", max: "id" }], two.add);
await one.until((answer) => answer.count === 1);
await two.until(([notes, max]) => notes.rows[0].title === "Größe" && max.value === 1);
await db.write({ insert: "Note", value: { id: 2, title: "ü".repeat(200_000) } });
await one.until((answer) => answer.count === 2);
await two.until(([notes]) => notes.rows[1]?.title === "ü".repeat(200_000));
stop();

// A mistake in a query is told once, and is not tried again.
const error = await new Promise((resolve) => db.live({ from: "Note", where: "nonsense" }, assert.fail, resolve));
assert.equal(error.status, 400);

console.log("restart the server");
await once(process.stdin, "data");
await db.write({ insert: "Note", value: { id: 3, title: "" } });
await two.until(([, max]) => max.value === 3);
const late = new Promise((resolve) => setTimeout(resolve, 1000, "nothing"));
assert.equal(await Promise.race([one.until((answer) => answer.count === 3), late]), "nothing");

// An error of the program itself is told once too.
let calls = 0;
const mistake = new Error("a mistake");
const told = await new Promise((resolve) => db.live({ from: "Note", count: true }, () => { calls++; throw mistake; }, resolve));
assert.equal(told, mistake);
await late;
assert.equal(calls, 1);
console.log("all is well");
process.exit();
