// 代码生成页：从已有的 Mapper 填好包名，预览时发出去的设置。运行：node --test tests/web/*.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

const calls = [];
const answers = {
  codegenOptions: () => ({
    sources: [{ sourceId: "s", name: "MyBatisX / application-dev.yml", driver: "mysql", connected: true }],
    // 没在设置里填过时，插件给的就是默认值。
    settings: { moduleDir: "", basePackage: "com.example", entityPackage: "entity", mapperPackage: "mapper" },
  }),
  codegenSchemas: () => ({ schemas: ["shop"] }),
  codegenTables: () => ({ tables: [{ name: "sys_dept" }] }),
  codegenTable: () => ({ schema: { columns: [] } }),
};
let waiting = 0;
let receive;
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
        receive(JSON.stringify({ op: "rpc-result", id, ok: true, data: answers[method]?.(params) ?? {} }));
      });
    },
  },
};

async function settle() {
  for (let quiet = 0; quiet < 3; quiet = waiting ? 0 : quiet + 1) {
    await new Promise((resolve) => setTimeout(resolve));
  }
}

function container() {
  const elements = new Map();
  const make = () => ({
    innerHTML: "",
    contains: () => false,
    addEventListener() {},
    parentElement: { querySelector: () => ({}) },
    querySelectorAll: () => [],
    querySelector(selector) {
      if (!elements.has(selector)) elements.set(selector, { ...make(), scrollIntoView() {} });
      return elements.get(selector);
    },
  });
  return make();
}

// 每个测试要一份新的页面状态。
let copies = 0;
async function page(mappers) {
  const { renderCodeGen } = await import(`../../web/codegen.js?copy=${copies++}`);
  const root = container();
  const app = { isZh: false, toast() {}, snapshot: { root: "/p", mappers, xmlMappers: [] } };
  renderCodeGen(root, app);
  await settle();
  const value = (key) => root.innerHTML.match(new RegExp(`data-setting="${key}" value="([^"]*)"`))?.[1];
  return { root, value };
}

const mapper = (module, fqn, entityPackage) => ({
  fqn,
  entityPackage,
  path: `/p/${module}src/main/java/${fqn.replaceAll(".", "/")}.java`,
});

test("a project with one module gets its packages from its mappers", async () => {
  const { value } = await page([
    mapper("", "com.acme.shop.mapper.OrderMapper", "com.acme.shop.domain"),
    mapper("", "com.acme.shop.mapper.UserMapper", "com.acme.shop.domain"),
    mapper("", "com.acme.shop.mapper.ReportMapper", "com.acme.shop.domain.vo"),
  ]);
  assert.equal(value("basePackage"), "com.acme.shop");
  assert.equal(value("entityPackage"), "domain");
  assert.equal(value("mapperPackage"), "mapper");
});

test("entities of a shared module do not decide where new ones go", async () => {
  const { root, value } = await page([
    mapper("system/", "com.ry.system.mapper.SysDeptMapper", "com.ry.common.core.domain.entity"),
    mapper("system/", "com.ry.system.mapper.SysUserMapper", "com.ry.common.core.domain.entity"),
    mapper("system/", "com.ry.system.mapper.SysConfigMapper", "com.ry.system.domain"),
    mapper("quartz/", "com.ry.quartz.dao.JobDao", null),
  ]);
  assert.match(root.innerHTML, /id="cg-module"/);
  const choose = async (index) => {
    const select = root.querySelector("#cg-module");
    select.value = String(index);
    select.onchange();
    await settle();
  };
  await choose(1);
  assert.equal(value("moduleDir"), "system");
  assert.equal(value("basePackage"), "com.ry.system");
  assert.equal(value("entityPackage"), "domain");
  // 看不出来的用默认的，不留下前一个模块的。
  await choose(0);
  assert.equal(value("basePackage"), "com.ry.quartz");
  assert.equal(value("entityPackage"), "entity");
  assert.equal(value("mapperPackage"), "dao");
});
