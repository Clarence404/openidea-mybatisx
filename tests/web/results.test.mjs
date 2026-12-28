// 查询结果窗口。运行：node --test tests/web/*.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

const app = { innerHTML: "" };
let receive;
globalThis.document = { documentElement: {}, querySelector: (selector) => (selector === "#app" ? app : {}) };
globalThis.window = { openidea: { onMessage: (listener) => (receive = listener), postMessage() {} } };
await import("../../web/sql-results.js");
const show = (message) => receive(JSON.stringify({ op: "init", locale: "en-US", ...message }));

test("a result that does not fit into one message shows the reason, not an empty table", () => {
  show({ id: null, ok: false, error: "invalid: This is too much to show" });
  assert.match(app.innerHTML, />This is too much to show</);
  assert.doesNotMatch(app.innerHTML, /No rows|0 ms/);
  show({ statementId: "list", columns: [{ name: "id" }], rows: [["7"], ["8"]], elapsedMs: 3 });
  assert.match(app.innerHTML, />8</);
  assert.match(app.innerHTML, /2 rows/);
});
