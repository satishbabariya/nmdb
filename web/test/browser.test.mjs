// Runs the package in real browsers: `npm test`, or `BROWSERS=chromium,firefox,webkit npm test`.

import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import { serve } from "./serve.mjs";

const playwright = createRequire(import.meta.url)("playwright");
const SCHEMA = {
  version: 1,
  classes: {
    Note: {
      properties: {
        id: { type: "int", key: true },
        title: "string",
        created: { type: "date", optional: true },
        data: { type: "binary", optional: true },
        folder: "Folder",
      },
    },
    Folder: { properties: { name: { type: "string", key: true } } },
  },
};

for (const name of (process.env.BROWSERS ?? "chromium").split(",")) {
  describe(name, { timeout: 120_000 }, () => {
    let browser;
    before(async () => {
      if (name !== "webkit") browser = await playwright[name].launch();
    });
    after(async () => {
      await browser?.close();
    });

    /** A new user. The ordinary contexts are private windows, and those of WebKit have no place for files, so there it gets a folder. */
    async function newUser() {
      if (browser) {
        const context = await browser.newContext();
        return { context, leave: () => context.close() };
      }
      const folder = await mkdtemp(join(tmpdir(), "nmdb-"));
      const context = await playwright[name].launchPersistentContext(folder);
      const leave = async () => {
        await context.close();
        await rm(folder, { recursive: true, force: true });
      };
      return { context, leave };
    }

    /** Runs `body` with a function that opens tabs of a new user, in which `db` is the open database. */
    async function withTabs(body) {
      const { context, leave } = await newUser();
      // WebKit keeps the files of a site in one place for all folders, so each user gets a site too.
      const server = await serve();
      const errors = [];
      const newTab = async (schema = SCHEMA, options = {}) => {
        const page = await context.newPage();
        page.on("pageerror", (error) => errors.push(error));
        await page.goto(`${server.address}/test/page.html`);
        await page.evaluate(
          async ([schema, options]) => {
            Object.assign(globalThis, await import("/src/nmdb.js"));
            globalThis.open = (schema, options) => openDatabase("test", schema, options);
            globalThis.fails = (promise) => promise.then(() => null, (error) => error.kind ?? String(error));
            /** The browser can need a moment to tell the others that a tab is gone. The same `put` can be made twice. */
            globalThis.put = async (id) => {
              const write = () => db.write({ put: "Note", value: { id, title: "" } });
              await write().catch((error) => (error.kind === "interrupted" ? write() : Promise.reject(error)));
            };
            /** Waits until the live answer is this one. */
            globalThis.follow = (query) => {
              const seen = [];
              const stop = db.live(query, (answer) => seen.push(answer), (error) => seen.push({ error: error.kind ?? error.message }));
              const until = async (wanted) => {
                const end = Date.now() + 15_000;
                while (JSON.stringify(seen.at(-1)) !== JSON.stringify(wanted)) {
                  if (Date.now() > end) throw new Error(`waited for ${JSON.stringify(wanted)}, and got ${JSON.stringify(seen)}`);
                  await new Promise((resolve) => setTimeout(resolve, 5));
                }
              };
              return { seen, stop, until };
            };
            if (schema) globalThis.db = await open(schema, options);
          },
          [schema, options],
        );
        return page;
      };
      try {
        await body(newTab, context);
        assert.deepEqual(errors, []);
      } finally {
        await leave();
        server.close();
      }
    }

    test("keeps objects after the page is closed", () =>
      withTabs(async (newTab) => {
        const first = await newTab();
        const written = await first.evaluate(async () => {
          const created = new Date("2027-01-31T12:00:00.123Z");
          const results = await db.write(
            { put: "Folder", value: { name: "Home" } },
            { insert: "Note", value: { id: 1, title: "größe 東京", created, data: new Uint8Array([0, 1, 255]), folder: "Home" } },
            { insert: "Note", value: { id: 2, title: "Bread" } },
          );
          const byDate = await db.read({ from: "Note", where: "created == $0 AND data == $1", arguments: [created, new Uint8Array([0, 1, 255])] });
          await db.write({ expect: "Note", where: "created == $0 AND data == $1", arguments: [created, new Uint8Array([0, 1, 255])], count: 1 });
          return { results, count: byDate.rows.length };
        });
        assert.deepEqual(written, { results: [{ new: true }, { new: true }, { new: true }], count: 1 });
        await first.close();

        const second = await newTab();
        assert.deepEqual(await second.evaluate(() => db.read({ from: "Note", sort: ["id"] })), {
          rows: [
            { id: 1, title: "größe 東京", created: "2027-01-31T12:00:00.123Z", data: "AAH/", folder: "Home" },
            { id: 2, title: "Bread", created: null, data: null, folder: null },
          ],
          more: false,
        });
      }));

    test("reports errors, and a failed write changes nothing", () =>
      withTabs(async (newTab) => {
        const page = await newTab();
        const kinds = await page.evaluate(async () => [
          await fails(db.write({ insert: "Note", value: { id: 1, title: "a" } }, { insert: "Note", value: { id: 1, title: "b" } })),
          await fails(db.read({ from: "Note", where: "nothing == 1" })),
          await fails(db.read({ from: "Nothing" })),
          await fails(openDatabase("other", { classes: { A: {} } })),
          (await db.read({ from: "Note", count: true })).count,
          await new Promise((resolve) => db.live({ from: "Note", where: "nothing == 1" }, () => resolve("no error"), (error) => resolve(error.kind))),
          await new Promise((resolve) => db.live([], resolve)),
          await new Promise((resolve) => db.live({ from: "Note" }, () => { throw new Error("mine"); }, (error) => resolve(error.message))),
        ]);
        assert.deepEqual(kinds, ["duplicateKey", "query", "invalidRequest", "invalidRequest", 0, "query", [], "mine"]);
      }));

    test("live queries follow the changes of all tabs", () =>
      withTabs(async (newTab) => {
        // The order of the classes and properties makes no difference.
        const turned = { classes: { Folder: SCHEMA.classes.Folder, Note: SCHEMA.classes.Note }, version: 1 };
        const [a, b] = [await newTab(), await newTab(turned)];
        for (const page of [a, b]) {
          await page.evaluate(() => {
            globalThis.both = follow([{ from: "Note", count: true }, { from: "Note", max: "id" }]);
            return both.until([{ count: 0 }, { value: null }]);
          });
        }
        await a.evaluate(() => db.write({ insert: "Note", value: { id: 1, title: "a" } }));
        await b.evaluate(() => db.write({ insert: "Note", value: { id: 5, title: "b" } }));
        for (const page of [a, b]) {
          const seen = await page.evaluate(async () => {
            await both.until([{ count: 2 }, { value: 5 }]);
            both.stop();
            return both.seen;
          });
          // Both answers are always of one version.
          for (const [{ count }, { value }] of seen) assert.equal(value, { 0: null, 1: 1, 2: 5 }[count]);
        }
      }));

    test("another tab takes over when one is closed", () =>
      withTabs(async (newTab) => {
        const tabs = [await newTab(), await newTab(), await newTab()];
        for (const page of tabs) {
          await page.evaluate(() => {
            globalThis.count = follow({ from: "Note", count: true });
            globalThis.both = follow([{ from: "Note", count: true }, { from: "Note", max: "id" }]);
          });
        }
        for (let id = 1; tabs.length > 0; id++) {
          await tabs.at(-1).evaluate((id) => put(id), id);
          for (const page of tabs) await page.evaluate((id) => Promise.all([count.until({ count: id }), both.until([{ count: id }, { value: id }])]), id);
          // Also when another tab answers, both answers are of one version.
          const isSame = () => both.seen.every(([{ count }, { value }]) => count === (value ?? 0));
          for (const page of tabs) assert.ok(await page.evaluate(isSame));
          await tabs.shift().close();
        }
      }));

    test("many tabs write at the same time", () =>
      withTabs(async (newTab) => {
        const tabs = await Promise.all([1, 2, 3].map(() => newTab()));
        const write = async (tab) => {
          for (let index = 0; index < 40; index++) await db.write({ insert: "Note", value: { id: 100 * tab + index, title: "x".repeat(index) } });
        };
        await Promise.all(tabs.map((page, tab) => page.evaluate(write, tab)));
        assert.deepEqual(await tabs[2].evaluate(() => db.read({ from: "Note", count: true })), { count: 120 });
      }));

    test("a tab can be closed while it writes", () =>
      withTabs(async (newTab) => {
        let written = 0;
        for (let round = 0; round < 4; round++) {
          const page = await newTab();
          const { count, max } = await page.evaluate(async () => {
            const [{ count }, { value }] = [await db.read({ from: "Note", count: true }), await db.read({ from: "Note", max: "id" })];
            return { count, max: value };
          });
          assert.ok(count >= written, `${count} of ${written} notes are there`);
          // Each write has two notes, so there is never one without the other.
          assert.deepEqual([count % 2, max], [0, count || null]);
          await page.exposeFunction("report", (count) => (written = count));
          await page.evaluate((count) => {
            (async () => {
              for (let id = count + 1; ; id += 2) {
                const note = (id) => ({ insert: "Note", value: { id, title: "x".repeat((id * 7919) % 20_000) } });
                await db.write(note(id), note(id + 1));
                report(id + 1);
              }
            })();
          }, count);
          await new Promise((resolve) => setTimeout(resolve, 150 + 70 * round));
          await page.close();
        }
        assert.ok(written > 8);
      }));

    test("a tab with a newer version ends the older ones", () =>
      withTabs(async (newTab) => {
        const old = [await newTab(), await newTab()];
        await old[0].evaluate(() => db.write({ insert: "Note", value: { id: 1, title: "Milk" } }));
        await old[1].evaluate(() => (globalThis.all = follow({ from: "Note", count: true })).until({ count: 1 }));
        const properties = { id: { type: "int", key: true }, name: { type: "string", was: "title" } };
        const newer = await newTab({ version: 2, classes: { Note: { properties } } });
        assert.deepEqual((await newer.evaluate(() => db.read({ from: "Note" }))).rows, [{ id: 1, name: "Milk" }]);
        for (const page of old) assert.equal(await page.evaluate(() => fails(db.read({ from: "Note" }))), "outdated");
        await old[1].evaluate(() => all.until({ error: "outdated" }));
        const late = await newTab(null);
        assert.notEqual(await late.evaluate((schema) => fails(open(schema)), SCHEMA), null);
        const other = { version: 2, classes: SCHEMA.classes };
        assert.equal(await late.evaluate((schema) => fails(open(schema)), other), "otherClasses");
      }));

    test("a hidden tab gives the file to others", () =>
      withTabs(async (newTab) => {
        const [hidden, other] = [await newTab(), await newTab()];
        const setHidden = (isHidden) => {
          Object.defineProperty(document, "hidden", { value: isHidden, configurable: true });
          document.dispatchEvent(new Event("visibilitychange"));
        };
        await hidden.evaluate(() => (globalThis.count = follow({ from: "Note", count: true })).until({ count: 0 }));
        await hidden.evaluate(setHidden, true);
        await other.evaluate(() => put(1));
        await hidden.evaluate(() => count.until({ count: 1 }));
        await other.close();
        // Nobody has the file after a second, but the database is still open.
        await new Promise((resolve) => setTimeout(resolve, 1500));
        const cleaner = await newTab(null);
        assert.equal(await cleaner.evaluate(() => fails(deleteDatabase("test"))), "inUse");
        // It can still use the database.
        await hidden.evaluate(() => put(2));
        await hidden.evaluate(() => count.until({ count: 2 }));
        await hidden.evaluate(setHidden, false);
        await hidden.evaluate(() => put(3));
        await hidden.evaluate(() => count.until({ count: 3 }));
      }));

    test("a database in memory is for one page", () =>
      withTabs(async (newTab) => {
        const [a, b] = [await newTab(SCHEMA, { inMemory: true }), await newTab(SCHEMA, { inMemory: true })];
        await a.evaluate(() => db.write({ insert: "Note", value: { id: 1, title: "" } }));
        const count = () => db.read({ from: "Note", count: true });
        assert.deepEqual([await a.evaluate(count), await b.evaluate(count)], [{ count: 1 }, { count: 0 }]);
        assert.equal(await a.evaluate(() => fails(db.export())), "notAllowed");
      }));

    test("files can be copied, imported and deleted", () =>
      withTabs(async (newTab) => {
        const page = await newTab();
        const result = await page.evaluate(async (schema) => {
          await db.write({ insert: "Note", value: { id: 7, title: "Milk" } });
          const bytes = await db.export();
          const kinds = [await fails(importDatabase("test", bytes)), await fails(deleteDatabase("test"))];
          await importDatabase("a/b ü", bytes);
          kinds.push(await fails(importDatabase("a/b ü", bytes)));
          const copy = await openDatabase("a/b ü", schema);
          const { rows } = await copy.read({ from: "Note" });
          await copy.close();
          kinds.push(await fails(copy.read({ from: "Note" })));
          await deleteDatabase("a/b ü");
          await deleteDatabase("never there");
          const empty = await openDatabase("a/b ü", schema);
          await importDatabase("broken", new TextEncoder().encode("this is no database. ".repeat(500)));
          kinds.push(await fails(openDatabase("broken", schema)));
          return { kinds, title: rows[0].title, count: (await empty.read({ from: "Note", count: true })).count };
        }, SCHEMA);
        assert.deepEqual(result.kinds.slice(0, 4), ["inUse", "inUse", "alreadyThere", "closed"]);
        assert.ok(result.kinds[4]);
        assert.deepEqual([result.title, result.count], ["Milk", 0]);
      }));
  });
}
