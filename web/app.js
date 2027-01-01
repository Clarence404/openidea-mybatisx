import { applyHostTheme, bridge } from "./bridge.js";
import { TABS, setLocale, text } from "./i18n.js";
import { renderCodeGen, resetCodeGen } from "./codegen.js";
import { openStatement, renderDynamicSql } from "./dynamicsql.js";
import { renderMappers } from "./mappers.js";
import { MapperReader } from "./reader.js";
import { openLog, renderSqlLog } from "./sqllog.js";
import { forgetBodies } from "./statement.js";
import { renderTemplates, resetTemplates } from "./templates.js";
import { renderWrappers, resetWrappers } from "./wrappers.js";
import { errorMessage, escapeHtml, redraw } from "./util.js";

const EMPTY_SNAPSHOT = {
  root: "",
  detectedFrameworks: [],
  connectedSources: [],
  list: [],
  mappers: [],
  xmlMappers: [],
  issues: [],
  defaultFramework: "auto",
  defaultDialect: "mysql",
};

const DEMO_SNAPSHOT = {
  ...EMPTY_SNAPSHOT,
  root: "/demo-project",
  detectedFrameworks: ["mybatis-plus"],
  connectedSources: [{ sourceId: "demo", name: "Demo MySQL", driver: "mysql", database: "demo" }],
  mappers: [
    {
      fqn: "com.example.mapper.UserMapper",
      simpleName: "UserMapper",
      path: "/demo-project/src/main/java/com/example/mapper/UserMapper.java",
      language: "java",
      framework: "mybatis-plus",
      entityType: "com.example.entity.User",
      range: { start: { line: 7, character: 17 }, end: { line: 7, character: 27 } },
      methods: [
        {
          name: "selectByStatus",
          returnType: "List<User>",
          range: { start: { line: 9, character: 9 }, end: { line: 9, character: 23 } },
          params: [{ name: "status", javaType: "String", paramAnnotation: "status" }],
        },
      ],
    },
  ],
  xmlMappers: [
    {
      path: "/demo-project/src/main/resources/mapper/UserMapper.xml",
      namespace: "com.example.mapper.UserMapper",
      statements: [
        {
          id: "selectByStatus",
          kind: "select",
          range: { start: { line: 6, character: 16 }, end: { line: 6, character: 30 } },
          resultType: "com.example.entity.User",
          resultMap: null,
        },
      ],
    },
  ],
  issues: [
    {
      path: "/demo-project/src/main/java/com/example/mapper/UserMapper.java",
      line: 11,
      range: { start: { line: 11, character: 9 }, end: { line: 11, character: 22 } },
      severity: "warning",
      code: "MB103",
      message: "Mapper XML 缺少对应语句",
    },
  ],
};

const state = {
  snapshot: EMPTY_SNAPSHOT,
  locale: "en",
  isZh: false,
  loading: true,
  // 没读到时的原因，可能是空的；`null` 表示没有失败。
  loadFailed: null,
  refreshing: false,
  outOfDate: false,
  tab: "mappers",
  filter: "",
  toast: "",
  log: {
    raw: "",
    entries: [],
    summary: null,
    ignored: "",
    dialect: "",
    sourceId: "",
    results: {},
    errors: {},
    running: {},
  },
};

const RENDER = {
  mappers: renderMappers,
  codegen: renderCodeGen,
  sqllog: renderSqlLog,
  dynamicsql: renderDynamicSql,
  wrapper: renderWrappers,
  templates: renderTemplates,
};

// 每个标签页一个容器，只建一次：回复到得晚时画在自己的容器里，不会盖住用户正在用的页，
// 刷新或切换语言后也不会画到已经丢掉的元素上。
const app = document.querySelector("#app");
app.innerHTML = `
  <div class="mb-shell">
    <header id="header" class="mb-header"></header>
    <nav id="tabs" class="mb-tabs"></nav>
    <main id="content" class="mb-views">
      <div id="loading" class="mb-body"></div>
      ${TABS.map(([id]) => `<div class="mb-body" data-view="${id}" hidden></div>`).join("")}
    </main>
    <div id="toast" class="mb-toast" hidden></div>
  </div>
`;
const header = app.querySelector("#header");
const tabs = app.querySelector("#tabs");
const loading = app.querySelector("#loading");
const views = new Map([...app.querySelectorAll("[data-view]")].map((view) => [view.dataset.view, view]));

let toastTimer = 0;
// 读取 Mapper 的过程；演示数据没有。
let reader = null;
// 各标签页在读到新内容时怎么更新自己：整页重画会关掉打开的下拉框。
const progress = {};
const viewState = {
  get snapshot() {
    return state.snapshot;
  },
  get isZh() {
    return state.isZh;
  },
  get filter() {
    return state.filter;
  },
  set filter(value) {
    state.filter = value;
  },
  get reader() {
    return reader;
  },
  onProgress(tab, update) {
    progress[tab] = update;
  },
  log: state.log,
  toast: showToast,
  refresh,
};

function showToast(message) {
  state.toast = String(message || "");
  const element = document.querySelector("#toast");
  if (!element) return;
  element.textContent = state.toast;
  element.hidden = !state.toast;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    state.toast = "";
    element.hidden = true;
  }, 2800);
}

function useSnapshot(snapshot, locale) {
  if (locale) state.locale = locale;
  state.isZh = setLocale(state.locale);
  state.snapshot = { ...EMPTY_SNAPSHOT, ...snapshot };
  reader?.stop();
  reader = snapshot.list
    ? new MapperReader(state.snapshot, {
        rpc: (method, params) => bridge.rpc(method, params),
        onProgress: showProgress,
        idle: () => document.hidden || !window.innerWidth,
        // 点过「继续读」的，刷新后还读这么多。
        limit: reader?.limit,
      })
    : null;
  // 第一次的快照到之前，可能已经从编辑器打开了一条语句，它的内容留着。
  if (!state.loading) forgetBodies();
  state.loading = false;
  state.loadFailed = null;
  state.outOfDate = false;
  // 数据源、Wrapper 和内置模板的文字也重新读一遍，否则刷新后还是旧的。
  resetCodeGen();
  resetWrappers();
  resetTemplates();
  render();
  reader?.start();
}

let frameworks = "";
function showProgress() {
  const now = state.snapshot.detectedFrameworks.join();
  if (now !== frameworks) {
    frameworks = now;
    renderHeader();
  }
  if (!state.loading) progress[state.tab]?.();
}

async function load() {
  state.loading = true;
  state.loadFailed = null;
  render();
  // 收到 init 时由 onPush 画出来，这里只管没等到的情况。
  if (!(await bridge.requestInit()) && state.loading) {
    state.loadFailed = "";
    render();
  }
}

function render() {
  renderHeader();
  renderTabs();
  renderContent();
}

function renderHeader() {
  const zh = state.isZh;
  const refreshLabel = state.refreshing
    ? text(zh, "刷新中...", "Refreshing...")
    : state.outOfDate
      ? text(zh, "有改动，刷新", "Out of date, refresh")
      : text(zh, "刷新索引", "Refresh");
  redraw(
    header,
    `<div class="mb-title-group">
      <!-- 小鸟图标与插件的工具窗口图标保持一致。 -->
      <img class="mb-logo" src="./logo.svg" alt="MyBatisX" title="MyBatisX" />
      <span class="mb-title">MyBatisX</span>
      ${(state.snapshot.detectedFrameworks || []).map((name) => `<span class="mb-pill">${escapeHtml(name)}</span>`).join("")}
    </div>
    <button id="refresh" class="mb-btn ${state.outOfDate ? "stale" : ""}" ${state.refreshing || state.loading ? "disabled" : ""}
      title="${escapeHtml(state.outOfDate ? text(zh, "项目文件改过，面板里的内容可能不是最新的", "Project files changed. The panel may be out of date") : "")}">${refreshLabel}</button>`,
  );
  header.querySelector("#refresh").onclick = () => refresh(text(state.isZh, "索引已刷新", "Index refreshed"));
}

function renderTabs() {
  redraw(
    tabs,
    TABS.map(
      ([id, zhLabel, enLabel]) =>
        `<button class="mb-tab ${state.tab === id ? "active" : ""}" data-tab="${id}">${text(state.isZh, zhLabel, enLabel)}</button>`,
    ).join(""),
  );
  tabs.querySelector(".active").scrollIntoView({ block: "nearest", inline: "nearest" });
  tabs.querySelectorAll("[data-tab]").forEach((button) => {
    button.onclick = () => {
      state.tab = button.dataset.tab;
      renderTabs();
      renderContent();
    };
  });
}

function renderContent() {
  loading.hidden = !state.loading;
  for (const [id, view] of views) view.hidden = state.loading || id !== state.tab;
  if (state.loading) {
    // 还不知道界面语言，两种都写。
    loading.innerHTML = state.loadFailed !== null
      ? `<div class="mb-card mb-error-box">
          <div>没有读到项目的 Mapper，请重试。 Could not read the mappers.</div>
          <div>${escapeHtml(state.loadFailed)}</div>
          <div class="mb-row"><button id="load-retry" class="mb-btn">重试 Retry</button></div>
        </div>`
      : `<div class="mb-loading">正在读取 Mapper… Reading mappers…</div>`;
    const retry = loading.querySelector("#load-retry");
    if (retry) retry.onclick = load;
    return;
  }
  RENDER[state.tab](views.get(state.tab), viewState);
}

const CHECK_MS = 5000;
// 宿主会回收 5 分钟没有请求的插件：一直问就永远不会被回收，所以没人用面板时停下来。
const IN_USE_MS = 120000;
let lastUsed = Date.now();
let checking = false;

// 宿主切换语言、项目文件有改动时都不通知插件页面，只能自己问。
async function checkStatus() {
  if (checking || state.loading || state.refreshing || document.hidden || !window.innerWidth) return;
  if (Date.now() - lastUsed > IN_USE_MS) return;
  checking = true;
  try {
    const { locale, generation } = await bridge.rpc("status", {}, CHECK_MS);
    if (locale && locale !== state.locale) {
      // 检查结果、警告和内置模板里的文字由后端生成，要一起重新取。
      useSnapshot(await bridge.rpc("getSnapshot"), locale);
      return;
    }
    // 只提示，不自己刷新：用户可能正在填参数、看结果。
    const outOfDate = generation !== state.snapshot.generation;
    if (outOfDate !== state.outOfDate && !state.refreshing) {
      state.outOfDate = outOfDate;
      renderHeader();
    }
  } catch {
    // 插件正在重启时会失败，下次再问。
  } finally {
    checking = false;
  }
}

function used() {
  const away = Date.now() - lastUsed > CHECK_MS;
  lastUsed = Date.now();
  if (away) checkStatus();
}

async function refresh(done) {
  if (state.refreshing) return;
  state.refreshing = true;
  renderHeader();
  try {
    const snapshot = await bridge.rpc("refreshIndex");
    state.refreshing = false;
    useSnapshot(snapshot);
    showToast(done);
  } catch (error) {
    state.refreshing = false;
    renderHeader();
    showToast(errorMessage(error));
  }
}

applyHostTheme(window.openidea?.theme);
window.openidea?.onThemeChange?.((theme) => applyHostTheme(theme));
bridge.onPush((message) => {
  if (message.op === "show") openFromEditor(message);
  if (message.op !== "init") return;
  const loaded = !state.loading;
  if (!message.error) {
    useSnapshot(message.snapshot, message.locale);
    // 已经打开的面板又收到一次，是用户运行了「刷新面板」命令。
    if (loaded) showToast(text(state.isZh, "索引已刷新", "Index refreshed"));
  } else if (loaded) {
    showToast(errorMessage(message.error));
  } else {
    state.loadFailed = errorMessage(message.error);
    render();
  }
});

// 编辑器里的命令要看的语句或日志。快照可能还没到，到了以后画出来的就是它。
function openFromEditor(target) {
  if (target.tab === "sqllog") openLog(state.log, target.raw);
  else openStatement(target);
  state.tab = target.tab;
  render();
}

if (bridge.hosted) {
  load();
  setInterval(checkStatus, CHECK_MS);
  // 从别处回到面板时马上问一次。
  for (const event of ["pointerenter", "pointerdown", "keydown"]) document.documentElement.addEventListener(event, used, true);
  window.addEventListener("focus", used);
} else {
  state.log.raw =
    "==>  Preparing: SELECT id, user_name FROM user WHERE status = ? AND id > ?\n" +
    "==> Parameters: ACTIVE(String), 10(Long)\n" +
    "<==      Total: 3";
  useSnapshot(DEMO_SNAPSHOT, "zh");
}
