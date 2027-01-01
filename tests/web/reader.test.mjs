// 大项目：名单先出来，内容分批读，点开的先读。运行：node --test tests/web/*.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

globalThis.document = { documentElement: {}, querySelectorAll: () => [], hidden: false };
globalThis.window = {};
const { MapperReader } = await import("../../web/reader.js");
const { renderMappers } = await import("../../web/mappers.js");

const range = { start: { line: 1, character: 2 }, end: { line: 1, character: 3 } };
const name = (i) => `T${String(i).padStart(4, "0")}Mapper`;
const listed = (i, more) => ({ path: `/p/${name(i)}.java`, fqn: `a.${name(i)}`, sure: true, xml: `/p/${name(i)}.xml`, ...more });
const summary = (path) => {
  const fqn = `a.${path.slice(3, -5)}`;
  return { fqn, framework: "mybatis", range, methods: ["find", "count"], xml: path.replace(".java", ".xml"), statements: [["find", "select"]], issues: 1 };
};

// 插件：一批最多读 `size` 个。`calls` 是请求过的路径。
function plugin(size = 10) {
  const calls = [];
  const answers = {
    readMappers: ({ paths }) => ({ items: paths.slice(0, size).map(summary) }),
    mapperDetail: () => ({
      methods: [{ name: "find", returnType: "int", range, params: [{ name: "id", javaType: "Long" }] }],
      statements: [{ id: "find", kind: "select", range }],
    }),
    mapperIssues: ({ paths }) => ({ items: paths.map((path) => [{ path, code: "MB103", severity: "warning", message: "m", range }]) }),
  };
  const rpc = async (method, params) => {
    calls.push([method, params]);
    return answers[method](params);
  };
  return { calls, answers, rpc };
}

const wait = async (done) => {
  for (let i = 0; i < 5000 && !done(); i += 1) await new Promise((resolve) => setTimeout(resolve));
  assert.ok(done());
};

function container() {
  const elements = new Map();
  const make = () => ({
    innerHTML: "",
    contains: () => false,
    querySelectorAll: () => [],
    insertAdjacentHTML(_, html) {
      this.innerHTML += html;
    },
    querySelector(selector) {
      if (!elements.has(selector)) elements.set(selector, { ...make(), scrollIntoView() {} });
      return elements.get(selector);
    },
  });
  return make();
}

function open(snapshot, host) {
  const root = container();
  let update = () => {};
  const reader = new MapperReader(snapshot, { rpc: host.rpc, onProgress: () => update() });
  renderMappers(root, { isZh: false, filter: "", toast: assert.fail, snapshot, reader, onProgress: (_, fn) => (update = fn) });
  const html = (selector) => root.querySelector(selector).innerHTML;
  return { root, reader, html, rows: () => html("#mapper-tree").match(/data-mapper=/g)?.length ?? 0 };
}

test("names are there at once, the rest follows, and nothing is asked for twice", async () => {
  const host = plugin();
  const snapshot = { list: Array.from({ length: 300 }, (_, i) => listed(i)) };
  const { reader, html, root } = open(snapshot, host);
  assert.equal(snapshot.mappers.length, 300);
  assert.match(html("#mapper-progress"), /0 of 300/);
  reader.start();
  await wait(() => reader.complete);
  assert.equal(host.calls.filter(([method]) => method === "readMappers").length, 30);
  assert.equal(html("#mapper-progress"), "");
  assert.equal(root.querySelector("#mapper-issue-count").textContent, "300 issues");
  assert.equal(snapshot.xmlMappers.length, 300);
});

test("the mapper being opened is read before the others", async () => {
  const host = plugin(1);
  const reader = new MapperReader({ list: Array.from({ length: 200 }, (_, i) => listed(i)) }, host);
  reader.start();
  await reader.first([`/p/${name(150)}.java`]);
  assert.equal(reader.byPath.get(`/p/${name(150)}.java`).methods.length, 2);
  assert.ok(reader.read < 5);
  reader.stop();
});

test("the plugin restarting does not start the reading over", async () => {
  const host = plugin();
  const read = host.answers.readMappers;
  let calls = 0;
  host.answers.readMappers = (params) => {
    calls += 1;
    if (calls === 3) throw new Error("restarting");
    return read(params);
  };
  const reader = new MapperReader({ list: Array.from({ length: 50 }, (_, i) => listed(i)) }, host);
  reader.start();
  await new Promise((resolve) => setTimeout(resolve, 1200));
  assert.ok(reader.complete);
  assert.equal(calls, 6);
});

test("a DAO shows up once it turns out to be a mapper, and a file that is gone leaves the list", async () => {
  const host = plugin();
  host.answers.readMappers = ({ paths }) => ({ items: paths.map((path) => (/0001|0002/.test(path) ? null : summary(path))) });
  const snapshot = { list: [listed(0, { sure: false }), listed(1, { sure: false }), listed(2), listed(3)] };
  const reader = new MapperReader(snapshot, host);
  assert.deepEqual(snapshot.mappers.map((item) => item.simpleName), [name(2), name(3)]);
  reader.start();
  await wait(() => reader.complete);
  assert.deepEqual(snapshot.mappers.map((item) => item.simpleName), [name(0), name(3)]);
});

test("reading stops at the limit, an opened mapper is still read, and the button reads on", async () => {
  const host = plugin(64);
  const at = (i) => `/p/${name(i)}.java`;
  const snapshot = { list: Array.from({ length: 10100 }, (_, i) => listed(i, { sure: i !== 9000 })) };
  const { root, reader, html } = open(snapshot, host);
  const still = async () => {
    await wait(() => !reader.running);
    const { length } = host.calls;
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(host.calls.length, length);
  };
  reader.start();
  await still();
  assert.equal(reader.read, 5000);
  assert.match(html("#mapper-progress"), /5000 of 10100[^]*data-read-more/);
  // 名字都在，包括读过才知道是不是 Mapper 的。
  assert.equal(snapshot.mappers.length, 10100);
  await reader.first([at(8000)]);
  await still();
  assert.equal(reader.read, 5001);
  assert.equal(reader.byPath.get(at(8000)).methods.length, 2);
  assert.ok(reader.paused);
  const click = (name) => ({ target: { closest: (selector) => (selector === name ? {} : null) } });
  root.querySelector("#mapper-progress").onclick(click("[data-read-more]"));
  assert.ok(reader.reading);
  await still();
  assert.equal(reader.read, 10001);
  root.querySelector("#mapper-progress").onclick(click("[data-read-more]"));
  await still();
  assert.ok(reader.complete);
  assert.equal(html("#mapper-progress"), "");
  const asked = host.calls.filter(([method]) => method === "readMappers").length;
  assert.ok(asked < 200);
});

test("a project at the limit is read to the end", async () => {
  const { reader, html } = open({ list: Array.from({ length: 5000 }, (_, i) => listed(i)) }, plugin(64));
  reader.start();
  await wait(() => !reader.running);
  assert.ok(reader.complete);
  assert.equal(html("#mapper-progress"), "");
});

test("the list draws 200 mappers, and more when scrolled to the end", async () => {
  const { root, rows } = open({ list: Array.from({ length: 450 }, (_, i) => listed(i)) }, plugin());
  assert.equal(rows(), 200);
  const list = root.querySelector("#mapper-list");
  const scroll = (top) => {
    Object.assign(list, { scrollTop: top, clientHeight: 500, scrollHeight: 6000 });
    list.onscroll();
  };
  scroll(0);
  assert.equal(rows(), 200);
  scroll(5400);
  assert.equal(rows(), 400);
  scroll(5400);
  assert.equal(rows(), 450);
  scroll(5400);
  assert.equal(rows(), 450);
  // 换个条件搜，又从头画起。
  root.querySelector("#mapper-filter").value = "T";
  root.querySelector("#mapper-filter").oninput();
  assert.equal(rows(), 200);
});

test("issues come 200 at a time", async () => {
  const host = plugin(64);
  const { root, reader, html } = open({ list: Array.from({ length: 450 }, (_, i) => listed(i)) }, host);
  const count = () => html("#mapper-issues").match(/mb-list-item/g)?.length ?? 0;
  reader.start();
  await wait(() => reader.complete && count() === 200);
  assert.match(html("#mapper-issues"), /250 more, show 200/);
  const more = { target: { closest: (selector) => (selector === "[data-more-issues]" ? {} : null) } };
  await root.querySelector("#mapper-issues").onclick(more);
  await wait(() => count() === 400);
  assert.match(html("#mapper-issues"), /50 more, show 50/);
});

test("parameters and positions are asked for when a method is shown", async () => {
  const host = plugin();
  const { root, reader, html } = open({ list: [listed(0)] }, host);
  reader.start();
  await wait(() => reader.complete);
  assert.equal(host.calls.some(([method]) => method === "mapperDetail"), false);
  root.querySelector("#mapper-tree").onclick({
    target: { closest: (selector) => (selector === "[data-method]" ? { dataset: { owner: `a.${name(0)}`, method: "find" } } : null) },
  });
  assert.match(html("#mapper-detail"), /Loading/);
  await wait(() => /Long/.test(html("#mapper-detail")));
  assert.match(html("#mapper-detail"), /data-open="xml"[^>]*\s+data-line="1" data-character="2"/);
});

test("when the plugin keeps failing the page says what is missing", async () => {
  const host = plugin();
  host.answers.readMappers = () => {
    throw new Error("broken");
  };
  const { reader, html } = open({ list: [listed(0)] }, host);
  reader.start();
  await new Promise((resolve) => setTimeout(resolve, 2300));
  assert.match(html("#mapper-progress"), /0 of 1 files were read[^]*Retry/);
});
