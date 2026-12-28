// 页面的行为：点了以后发出什么请求、显示什么。用几行代码代替浏览器和宿主，不用装依赖。
// 运行：node --test tests/web/*.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

const calls = [];
// 插件对每种请求的回复，测试里按需要换掉。
const answers = {
  statementText: () => ({ text: "select * from t" }),
  dynamicParams: () => ({ params: { name: "adm" } }),
};
let waiting = 0;
let receive = () => {};
globalThis.document = { documentElement: {}, querySelectorAll: () => [] };
globalThis.window = {
  openidea: {
    onMessage: (listener) => (receive = listener),
    postMessage(raw) {
      const { id, method, params } = JSON.parse(raw);
      calls.push([method, params]);
      waiting += 1;
      setTimeout(() => {
        waiting -= 1;
        let reply;
        try {
          reply = { ok: true, data: answers[method](params) };
        } catch (error) {
          reply = { ok: false, error: error.message };
        }
        receive(JSON.stringify({ op: "rpc-result", id, ...reply }));
      });
    },
  },
};
const { openStatement, renderDynamicSql } = await import("../../web/dynamicsql.js");
const { openLog, renderSqlLog } = await import("../../web/sqllog.js");
const { bodyHtml, forgetBodies } = await import("../../web/statement.js");

const sent = (method) => calls.filter(([name]) => name === method).map(([, params]) => params);

// 等到请求都有了回复，回复引出的请求也算。
async function settle() {
  for (let quiet = 0; quiet < 3; quiet = waiting ? 0 : quiet + 1) {
    await new Promise((resolve) => setTimeout(resolve));
  }
}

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

const appState = (statements) => ({
  isZh: false,
  toast: (message) => assert.fail(message),
  snapshot: {
    connectedSources: [{ sourceId: "s1", name: "dev", driver: "mysql" }],
    xmlMappers: [{ path: "/p/M.xml", namespace: "a.M", statements }],
  },
});
const select = (id) => ({ id, kind: "select" });

test("Run sends the SQL of the parameters that are in the form now", async () => {
  answers.renderDynamicSql = ({ params }) => ({ sql: `select * from t where name = '${params.name}'` });
  answers.executeSql = () => ({ columns: [{ name: "id", typeName: "int" }], rows: [["7"]] });
  const root = container();
  renderDynamicSql(root, appState([select("byName")]));
  // 不用先渲染。
  assert.doesNotMatch(root.innerHTML, /id="ds-run"[^>]* disabled/);
  root.querySelector("#ds-render").onclick();
  await settle();
  assert.match(root.innerHTML, /name = &#39;adm&#39;/);
  assert.equal(sent("executeSql").length, 0);

  const form = root.querySelector("#ds-params");
  form.value = '{"name": "admin"}';
  form.oninput();
  root.querySelector("#ds-run").onclick();
  await settle();
  assert.deepEqual(sent("executeSql"), [{ sourceId: "s1", sql: "select * from t where name = 'admin'", maxRows: 100 }]);
  assert.match(root.innerHTML, /name = &#39;admin&#39;/);
  assert.match(root.innerHTML, /<td>7<\/td>/);
});

test("Run says what is wrong with the parameters and sends nothing", async () => {
  const root = container();
  renderDynamicSql(root, appState([select("byName")]));
  const before = sent("executeSql").length;
  const form = root.querySelector("#ds-params");
  form.value = '{"name": ';
  form.oninput();
  root.querySelector("#ds-run").onclick();
  await settle();
  assert.match(root.innerHTML, /Parameters must be a JSON object/);
  assert.equal(sent("executeSql").length, before);
});

test("a long list is cut, says how much is left, and keeps the selected statement", async () => {
  const root = container();
  const state = appState(Array.from({ length: 7000 }, (_, i) => select(`q${i}`)));
  renderDynamicSql(root, state);
  assert.equal(root.innerHTML.match(/data-statement=/g).length, 200);
  assert.match(root.innerHTML, /6800 more/);
  const row = { dataset: { statement: "/p/M.xml#q6000" } };
  root.querySelector("#ds-statement-list").onclick({ target: { closest: () => row } });
  assert.equal(root.innerHTML.match(/data-statement=/g).length, 200);
  assert.match(root.innerHTML, /mb-tree-row active" data-statement="\/p\/M\.xml#q6000"/);
  await settle();
});

test("a statement opened from the editor is shown although the snapshot does not have it", async () => {
  const root = container();
  const before = sent("statementText").length;
  openStatement({ path: "/p/New.xml", id: "fresh", namespace: "a.New", kind: "select", body: "select <b/>", sql: "select 2", error: null });
  renderDynamicSql(root, appState([select("byName")]));
  await settle();
  for (const shown of [/data-statement="\/p\/New\.xml#fresh"/, />select &lt;b\/&gt;</, />select 2</, /every condition met/]) {
    assert.match(root.innerHTML, shown);
  }
  assert.equal(sent("statementText").length, before);
  openStatement({ path: "/p/New.xml", id: "fresh", kind: "select", body: "x", sql: null, error: "invalid: not here" });
  renderDynamicSql(root, appState([select("byName")]));
  assert.match(root.innerHTML, /mb-error-box">not here</);
});

test("the text of a statement is read once, again after a refresh, and again after an error", async () => {
  let text = "select 1";
  answers.statementText = () => ({ text });
  const statement = { path: "/p/B.xml", id: "x" };
  const before = sent("statementText").length;
  assert.match(bodyHtml(statement, false), /Loading/);
  bodyHtml(statement, false);
  await settle();
  assert.match(bodyHtml(statement, false), />select 1</);
  assert.equal(sent("statementText").length, before + 1);
  text = "select 2";
  forgetBodies();
  bodyHtml(statement, false);
  await settle();
  assert.match(bodyHtml(statement, false), />select 2</);

  answers.statementText = () => {
    throw new Error("gone");
  };
  forgetBodies();
  bodyHtml(statement, false);
  await settle();
  answers.statementText = () => ({ text: "back" });
  bodyHtml(statement, false);
  await settle();
  assert.match(bodyHtml(statement, false), />back</);
});

test("a log sent by the command is restored at once, with what could not be", async () => {
  answers.convertSqlLog = () => ({
    entries: [{ executableSql: "select 1", kind: "select" }],
    summary: { total: 1, selectCount: 1, insertCount: 0, updateCount: 0, deleteCount: 0 },
    errors: ["SQL 2 could not be restored"],
  });
  const root = container();
  const log = { raw: "", ignored: "sys_log", entries: [], results: {}, errors: {}, running: {} };
  openLog(log, "==>  Preparing: select 1");
  renderSqlLog(root, { ...appState([]), log });
  await settle();
  assert.deepEqual(sent("convertSqlLog"), [{ log: "==>  Preparing: select 1", ignoredTables: "sys_log" }]);
  assert.match(root.querySelector("#sql-results").innerHTML, />select 1</);
  assert.match(root.querySelector("#sql-summary").innerHTML, /SQL 2 could not be restored/);
  // 再画一次不会重新还原。
  renderSqlLog(root, { ...appState([]), log });
  await settle();
  assert.equal(sent("convertSqlLog").length, 1);
});
