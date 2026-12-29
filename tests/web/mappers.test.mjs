// 面板里的列表：搜索（什么算命中、怎么排、怎么标出来），展开和收起。
// 运行：node --test tests/web/*.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

globalThis.document = { documentElement: {}, querySelectorAll: () => [] };
// 宿主对每个请求都马上回复：不回复的话，进程要等请求超时才结束。
let receive = () => {};
globalThis.window = {
  openidea: {
    onMessage: (listener) => (receive = listener),
    postMessage: (raw) => receive(JSON.stringify({ op: "rpc-result", id: JSON.parse(raw).id, ok: true, data: { text: "", params: {} } })),
  },
};
const { renderMappers } = await import("../../web/mappers.js");
const { renderDynamicSql } = await import("../../web/dynamicsql.js");

// 代替标签页的容器：记下 HTML，按选择器给出能点、能填的元素。
function container() {
  const elements = new Map();
  const make = () => ({
    innerHTML: "",
    contains: () => false,
    querySelectorAll: () => [],
    querySelector(selector) {
      if (!elements.has(selector)) elements.set(selector, { ...make(), scrollIntoView() {} });
      return elements.get(selector);
    },
  });
  return make();
}

const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } };
const mapper = (fqn, ...methods) => ({
  fqn,
  simpleName: fqn.slice(fqn.lastIndexOf(".") + 1),
  path: `/p/${fqn}.java`,
  framework: "mybatis-plus",
  methods: methods.map((name) => ({ name, params: [], returnType: "int", range })),
});
const PLANS = "com.example.subscription.dao";
const mappers = [
  mapper(`${PLANS}.AddonMapper`, "findByIds"),
  mapper(`${PLANS}.PlanSubscriptionMapper`, "findByPlan"),
  mapper(`${PLANS}.SubscriptionMapper`, "findByUser", "countActive"),
  mapper("com.example.user.dao.UserMapper", "findById", "lockSubscribers"),
  mapper("com.example.zone.dao.ZoneMapper"),
];
const xmlMappers = [
  { path: "/p/UserMapper.xml", namespace: "com.example.user.dao.UserMapper", statements: ["findById", "oldSubscribers"].map((id) => ({ id, kind: "select", range })) },
  { path: "/p/AddonMapper.xml", namespace: `${PLANS}.AddonMapper`, statements: [{ id: "findByIds", kind: "select", range }] },
];
const issues = [{ path: `/p/${PLANS}.AddonMapper.java`, code: "MB1", severity: "warning", message: "m", range }];

function panel(filter = "") {
  const root = container();
  const appState = { isZh: false, filter: "", toast: assert.fail, snapshot: { mappers, xmlMappers, issues, connectedSources: [] } };
  renderMappers(root, appState);
  const tree = () => root.querySelector("#mapper-tree").innerHTML;
  const find = (pattern) => [...tree().matchAll(pattern)].map((m) => m[1]);
  // 点一行：`arrow` 是点在箭头上。
  const click = (attribute, dataset, arrow = false) =>
    root.querySelector("#mapper-tree").onclick({
      target: { closest: (selector) => (selector === `[${attribute}]` ? { dataset } : selector === ".mb-tree-caret" && arrow ? {} : null) },
    });
  const fqn = (name) => mappers.find((item) => item.simpleName === name).fqn;
  const self = {
    root,
    tree,
    search(text) {
      const input = root.querySelector("#mapper-filter");
      input.value = text;
      input.oninput();
      return self;
    },
    mappers: () => find(/data-mapper="[^"]*\.(\w+)"/g),
    methods: () => find(/data-(?:method|xml-statement)="(\w+)"/g),
    marked: () => [...new Set(find(/<mark>([^<]*)<\/mark>/g))],
    // 高亮的行：Mapper 或方法的名字。
    active: () => find(/active"[^>]*data-(?:mapper="[^"]*\.|(?:owner="[^"]*" data-)?(?:method|xml-statement)=")(\w+)"/g),
    detail: () => root.querySelector("#mapper-detail").innerHTML,
    clickMapper: (name) => click("data-mapper", { mapper: fqn(name) }),
    clickArrow: (name) => click("data-mapper", { mapper: fqn(name) }, true),
    clickMethod: (name, method) => click("data-method", { owner: fqn(name), method }),
    clickMore: (name) => click("data-more", { more: fqn(name) }),
    foldAll: () => root.querySelector("#mapper-fold").onclick(),
  };
  self.foldAll();
  return self.search(filter);
}

test("a mapper is found by its name, not by the package it is in", () => {
  const found = panel("subsc");
  // 名字以它开头的在前，名字里有的其次，最后是只有方法里有的。
  assert.deepEqual(found.mappers(), ["SubscriptionMapper", "PlanSubscriptionMapper", "UserMapper"]);
  assert.deepEqual(found.marked(), ["Subsc"]);
  assert.match(found.root.querySelector("#mapper-count").textContent, /^3 \/ 5/);
  // 检查结果和列表用同样的条件：没列出的 Mapper 的问题也不列。
  assert.doesNotMatch(found.root.querySelector("#mapper-issues").innerHTML, /MB1/);
});

test("a mapper found by its methods shows which ones", () => {
  assert.deepEqual(panel("subsc").methods(), ["lockSubscribers", "oldSubscribers"]);
  assert.deepEqual(panel("findBy").methods().slice(0, 1), ["findByIds"]);
});

test("with a dot the full name counts: the package, or Mapper.method as a log writes it", () => {
  const found = panel("example.subsc");
  assert.deepEqual(found.mappers(), ["AddonMapper", "PlanSubscriptionMapper", "SubscriptionMapper"]);
  assert.deepEqual(found.marked(), ["example.subsc"]);
  found.search("com.example.user.dao.UserMapper.findById");
  assert.deepEqual([found.mappers(), found.methods()], [["UserMapper"], ["findById"]]);
  assert.deepEqual(found.search("SubscriptionMapper.count").methods(), ["countActive"]);
});

test("nothing found by name says how to search the packages", () => {
  const found = panel("example");
  assert.deepEqual(found.mappers(), []);
  assert.match(found.tree(), /No matching mappers/);
  assert.match(found.tree(), /\.example/);
  assert.doesNotMatch(found.search("nowhere").tree(), /\.nowhere/);
});

test("the list starts folded, and a click opens a mapper or folds it again", () => {
  const list = panel();
  assert.deepEqual([list.mappers().length, list.methods()], [5, []]);
  list.clickMapper("SubscriptionMapper");
  assert.deepEqual(list.methods(), ["findByUser", "countActive"]);
  list.clickMapper("SubscriptionMapper");
  assert.deepEqual(list.methods(), []);
});

test("several mappers can be open, and one button folds them all", () => {
  const list = panel();
  const fold = list.root.querySelector("#mapper-fold");
  assert.equal(fold.disabled, true);
  list.clickMapper("AddonMapper");
  list.clickMapper("SubscriptionMapper");
  assert.deepEqual(list.methods(), ["findByIds", "findByUser", "countActive"]);
  assert.equal(fold.disabled, false);
  list.foldAll();
  assert.deepEqual([list.methods(), fold.disabled], [[], true]);
});

test("only the chosen row is highlighted, and the details are about that row", () => {
  const list = panel();
  list.clickMapper("UserMapper");
  assert.deepEqual(list.active(), ["UserMapper"]);
  assert.match(list.detail(), /3 XML|2 methods/);
  assert.match(list.detail(), /data-path="\/p\/UserMapper\.xml"/);
  list.clickMethod("UserMapper", "findById");
  assert.deepEqual(list.active(), ["findById"]);
  assert.match(list.detail(), /mb-detail-title">findById</);
  // 收起后看不到选中的方法了，改为选中它的 Mapper。
  list.clickMapper("UserMapper");
  assert.deepEqual([list.methods(), list.active()], [[], ["UserMapper"]]);
  assert.match(list.detail(), /mb-detail-title">UserMapper</);
});

test("the arrow opens a mapper and leaves the details alone", () => {
  const list = panel();
  list.clickMapper("UserMapper");
  list.clickMethod("UserMapper", "findById");
  list.clickArrow("SubscriptionMapper");
  assert.deepEqual(list.methods().slice(0, 2), ["findByUser", "countActive"]);
  assert.deepEqual(list.active(), ["findById"]);
  list.clickArrow("SubscriptionMapper");
  assert.deepEqual(list.methods(), ["findById", "lockSubscribers", "oldSubscribers"]);
});

test("a mapper without methods has no arrow, and its file can be opened", () => {
  const list = panel();
  assert.equal(list.tree().match(/aria-expanded/g).length, 4);
  list.clickMapper("ZoneMapper");
  assert.deepEqual(list.active(), ["ZoneMapper"]);
  assert.match(list.detail(), /data-path="\/p\/com\.example\.zone\.dao\.ZoneMapper\.java"/);
  assert.match(list.detail(), /no XML/);
  assert.equal(list.root.querySelector("#mapper-fold").disabled, true);
});

test("what a search opened can be folded, and the next search opens again", () => {
  const list = panel("subsc");
  list.clickArrow("UserMapper");
  assert.deepEqual(list.methods(), []);
  assert.deepEqual(list.search("subscr").methods(), ["lockSubscribers", "oldSubscribers"]);
  // 搜索不改变原来展开了哪些。
  assert.deepEqual(list.search("").methods(), []);
});

test("a method chosen in a search is still shown when the search is cleared", () => {
  const list = panel("lockSub");
  list.clickMethod("UserMapper", "lockSubscribers");
  assert.deepEqual([list.methods(), list.active()], [["lockSubscribers"], ["lockSubscribers"]]);
  assert.match(list.detail(), /lockSubscribers/);
  list.search("");
  assert.deepEqual(list.methods(), ["findById", "lockSubscribers", "oldSubscribers"]);
  assert.deepEqual(list.active(), ["lockSubscribers"]);
  // 选中的不在搜索结果里时，右边不显示它。
  assert.match(list.search("AddonMapper").detail(), /Select a mapper/);
});

test("many methods found in one mapper are cut, and the rest can be shown", () => {
  mappers.push(mapper("com.example.big.dao.BigMapper", ...Array.from({ length: 9 }, (_, i) => `loadRow${i}`)));
  try {
    const list = panel("loadRow");
    assert.equal(list.methods().length, 5);
    assert.match(list.tree(), /4 more/);
    list.clickMore("BigMapper");
    assert.equal(list.methods().length, 9);
  } finally {
    mappers.pop();
  }
});

test("the statement list of Dynamic SQL follows the same rules", () => {
  const root = container();
  renderDynamicSql(root, { isZh: false, toast: assert.fail, snapshot: { connectedSources: [], xmlMappers } });
  const input = root.querySelector("#ds-filter");
  const ids = (filter) => {
    input.value = filter;
    input.oninput();
    return [...root.querySelector("#ds-statement-list").innerHTML.matchAll(/data-statement="[^"#]*#(\w+)"/g)].map((m) => m[1]);
  };
  assert.deepEqual(ids("subsc"), ["oldSubscribers"]);
  assert.deepEqual(ids("example.subsc"), ["findByIds"]);
  assert.deepEqual(ids("addon"), ["findByIds"]);
  assert.deepEqual(ids("user.dao.UserMapper.findById"), ["findById"]);
  // 同名的语句分得出是哪个 Mapper 的。
  ids("findBy");
  assert.match(root.querySelector("#ds-statement-list").innerHTML, /<small>UserMapper<\/small>/);
});
