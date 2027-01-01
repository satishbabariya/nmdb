// `npm run types` checks that the types fit to these uses.

import { openDatabase, type NmdbError } from "../src/nmdb.js";

const db = await openDatabase("notes", {
  version: 1,
  classes: {
    Note: { properties: { id: { type: "int", key: true }, title: "string", folder: "Folder" } },
    Folder: { part: true, properties: { name: "string" } },
  },
});
await db.write({ insert: "Note", value: { id: 1, title: "a" } }, { delete: "Note", key: 1 });
const { rows, more } = await db.read({ from: "Note", where: "id == $0", arguments: [1, new Date()], sort: ["-id"] });
const title: string = rows[0].title;
const { count } = await db.read({ from: "Note", count: true });
const { row } = await db.read({ from: "Note", key: 1 });
const { value } = await db.read({ from: "Note", max: "id" });
const stop = db.live([{ from: "Note" }, { from: "Note", count: true }], ([all, { count }]) => console.log(all.rows.length + count), (error) => (error as NmdbError).kind);
db.live({ from: "Note", count: true }, ({ count }) => count + 1);
stop();
console.log(title, count, more, row?.id, value);

// @ts-expect-error
await db.read({ where: "id == 1" });
// @ts-expect-error
(await db.read({ from: "Note", count: true })).rows;
const counting = { from: "Note", count: true };
// @ts-expect-error
await db.read(counting);
const counted = { from: "Note", count: true } as const;
console.log((await db.read(counted)).count);
// @ts-expect-error
await db.write({ insert: "Note" });
