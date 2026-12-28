// 面板里不碰页面元素的函数。运行：node --test tests/web/util.test.mjs（Node 22 以上，不用装依赖）
import assert from "node:assert/strict";
import { test } from "node:test";

globalThis.document = { documentElement: {} };
const { setLocale } = await import("../../web/i18n.js");
const { filterItems } = await import("../../web/combo.js");
const { CHOOSE_AGAIN, currentSourceId, deniedCapability, errorMessage, hasSource, sourceOptionsHtml, tidySql, whileSame } = await import(
  "../../web/util.js"
);

const source = (sourceId, name) => ({ sourceId, name });

test("the first data source is chosen only when none was", () => {
  assert.equal(currentSourceId([source("a1", "a"), source("b1", "b")], ""), "a1");
  assert.equal(currentSourceId([source("a1", "a"), source("b1", "b")], "b1"), "b1");
  assert.equal(currentSourceId([], ""), "");
});

test("a data source that got another id is found by its name", () => {
  currentSourceId([source("h1", "one"), source("config:two", "two")], "config:two");
  assert.equal(currentSourceId([source("h1", "one"), source("h2", "two")], "config:two"), "h2");
});

test("a data source that is gone or ambiguous has to be chosen again", () => {
  currentSourceId([source("x1", "x"), source("y1", "y")], "y1");
  assert.equal(currentSourceId([source("x1", "x")], "y1"), CHOOSE_AGAIN);
  assert.equal(currentSourceId([source("y2", "y"), source("y3", "y")], "y1"), CHOOSE_AGAIN);
  // 下一次绘制也不能悄悄换成第一个。
  assert.equal(currentSourceId([source("x1", "x")], CHOOSE_AGAIN), CHOOSE_AGAIN);
  assert.equal(hasSource(CHOOSE_AGAIN), false);
  assert.match(sourceOptionsHtml([source("x1", "x")], CHOOSE_AGAIN, false, (s) => s.name), /^<option value="\?" selected>/);
});

test("a permission error names the permission that is missing", () => {
  setLocale("en");
  for (const capability of ["database.schema", "database.sources", "database.query", "run.output", "clipboard", "clipboard.read", "project.write"]) {
    const message = `permission denied: ${capability} is not granted`;
    assert.equal(deniedCapability(message), capability);
    assert.match(errorMessage(new Error(message)), new RegExp(` needs the ${capability} permission`));
  }
});

test("other refusals are not a missing permission", () => {
  for (const message of [
    "Access denied for user 'demo'@'localhost' (using password: YES)",
    "ERROR: permission denied for table t_order",
    "permission denied: project is not trusted is not granted",
    "permission denied: clipboard.read (the user refused) is not granted",
  ]) {
    assert.equal(deniedCapability(message), "", message);
  }
  assert.match(errorMessage("permission denied: project is not trusted is not granted"), /not trusted/);
  assert.equal(errorMessage("ERROR: permission denied for table t_order"), "ERROR: permission denied for table t_order");
});

test("errors carry no english prefix", () => {
  setLocale("zh-CN");
  assert.equal(errorMessage(new Error("invalid: 请选择数据源")), "请选择数据源");
  assert.match(errorMessage("permission denied: clipboard is not granted"), /复制到剪贴板需要 clipboard 权限/);
});

test("a reply counts only while its question still stands", () => {
  const state = { table: "a", settings: { author: "" } };
  const same = whileSame(() => [state.table, state.settings]);
  assert.equal(same(), true);
  state.settings.author = "me";
  assert.equal(same(), false);
  state.settings.author = "";
  state.table = "b";
  assert.equal(same(), false);
});

test("the search box matches every word and puts names first", () => {
  const items = [
    { value: "t_user_order", detail: "用户订单" },
    { value: "order_item", detail: "订单明细" },
  ];
  assert.deepEqual(filterItems(items, "ORDER").map((item) => item.value), ["order_item", "t_user_order"]);
  assert.deepEqual(filterItems(items, "订单 用户").map((item) => item.value), ["t_user_order"]);
  assert.equal(filterItems(items, " ").length, 2);
});

test("rendered SQL is shown without the blank lines and indentation its tags leave behind", () => {
  const rendered = "\n        select id\n        from orders\n        WHERE status = 'PAID'\n            \n            \n                and customer_id in (1,2)\r\n        order by id\n    ";
  assert.equal(
    tidySql(rendered),
    "select id\nfrom orders\nWHERE status = 'PAID'\n        and customer_id in (1,2)\norder by id",
  );
  assert.equal(tidySql("select 1"), "select 1");
  assert.equal(tidySql(undefined), "");
});
