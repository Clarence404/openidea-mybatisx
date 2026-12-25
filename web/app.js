import { applyHostTheme, bridge } from "./bridge.js";
import { TABS, setLocale, text } from "./i18n.js";
import { renderCodeGen, resetCodeGen } from "./codegen.js";
import { renderDynamicSql } from "./dynamicsql.js";
import { renderMappers } from "./mappers.js";
import { renderSqlLog } from "./sqllog.js";
import { renderTemplates, resetTemplates } from "./templates.js";
import { renderWrappers, resetWrappers } from "./wrappers.js";
import { errorMessage, escapeHtml } from "./util.js";

const EMPTY_SNAPSHOT = {
  root: "",
  detectedFrameworks: [],
  connectedSources: [],
  mappers: [],
  xmlMappers: [],
  entities: [],
  tables: [],
  issues: [],
  templates: [],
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
          rawBody: "SELECT * FROM user WHERE status = #{status}",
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
  loadFailed: false,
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
  },
};

const app = document.querySelector("#app");
let toastTimer = 0;
const viewState = {
  get snapshot() {
    return state.snapshot;
  },
  set snapshot(value) {
    state.snapshot = value;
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
  log: state.log,
  toast: showToast,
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

function applyInit(message) {
  if (message.locale) state.locale = message.locale;
  state.isZh = setLocale(state.locale);
  if (message.snapshot) state.snapshot = { ...EMPTY_SNAPSHOT, ...message.snapshot };
  state.loading = false;
  state.loadFailed = false;
  state.toast = "";
  renderShell();
}

async function load() {
  state.loading = true;
  state.loadFailed = false;
  renderContent();
  const message = await bridge.requestInit();
  if (message) {
    applyInit(message);
  } else if (state.loading) {
    state.loadFailed = true;
    renderContent();
  }
}

function renderShell() {
  const zh = state.isZh;
  const frameworks = state.snapshot.detectedFrameworks || [];
  app.innerHTML = `
    <div class="mb-shell">
      <header class="mb-header">
        <div class="mb-title-group">
          <!-- 小鸟图标与插件的工具窗口图标保持一致。 -->
          <img class="mb-logo" src="./logo.svg" alt="MyBatisX" title="MyBatisX" />
          <span class="mb-title">MyBatisX</span>
          ${frameworks.map((name) => `<span class="mb-pill">${escapeHtml(name)}</span>`).join("")}
        </div>
        <button id="refresh" class="mb-btn">${text(zh, "刷新索引", "Refresh")}</button>
      </header>
      <nav class="mb-tabs">
        ${TABS.map(
          ([id, zhLabel, enLabel]) =>
            `<button class="mb-tab ${state.tab === id ? "active" : ""}" data-tab="${id}">${text(zh, zhLabel, enLabel)}</button>`,
        ).join("")}
      </nav>
      <main id="content" class="mb-body"></main>
      <div id="toast" class="mb-toast" ${state.toast ? "" : "hidden"}>${escapeHtml(state.toast)}</div>
    </div>
  `;
  app.querySelector("#refresh").onclick = refresh;
  app.querySelectorAll("[data-tab]").forEach((button) => {
    button.onclick = () => {
      state.tab = button.dataset.tab;
      app.querySelectorAll("[data-tab]").forEach((item) => {
        item.classList.toggle("active", item.dataset.tab === state.tab);
      });
      renderContent();
    };
  });
  renderContent();
}

function renderContent() {
  const content = app.querySelector("#content");
  if (!content) return;
  content.onclick = null;
  content.oninput = null;
  if (state.loading) {
    content.innerHTML = state.loadFailed
      ? `<div class="mb-card mb-error-box">
          <div>没有读到项目的 Mapper，请重试。 Could not read the mappers.</div>
          <div class="mb-row"><button id="load-retry" class="mb-btn">重试 Retry</button></div>
        </div>`
      : `<div class="mb-loading">Loading MyBatisX...</div>`;
    const retry = content.querySelector("#load-retry");
    if (retry) retry.onclick = load;
    return;
  }
  if (state.tab === "mappers") {
    renderMappers(content, viewState);
  } else if (state.tab === "sqllog") {
    renderSqlLog(content, viewState);
  } else if (state.tab === "codegen") {
    renderCodeGen(content, viewState);
  } else if (state.tab === "dynamicsql") {
    renderDynamicSql(content, viewState);
  } else if (state.tab === "wrapper") {
    void renderWrappers(content, viewState);
  } else {
    renderTemplates(content, viewState);
  }
}

const LOCALE_CHECK_MS = 3000;
let checkingLocale = false;

// 宿主切换语言时不通知插件页面，只能自己问；面板收起或不可见时不问。
async function followLocale() {
  if (checkingLocale || state.loading || document.hidden || !window.innerWidth) return;
  checkingLocale = true;
  try {
    const { locale } = await bridge.rpc("locale", {}, 5000);
    if (!locale || locale === state.locale) return;
    // 检查结果、警告和内置模板里的文字由后端生成，要一起重新取。
    const snapshot = await bridge.rpc("getSnapshot");
    resetCodeGen();
    resetWrappers();
    resetTemplates();
    applyInit({ locale, snapshot });
  } catch {
    // 插件正在重启时会失败，下次再问。
  } finally {
    checkingLocale = false;
  }
}

async function refresh() {
  const button = app.querySelector("#refresh");
  if (button) {
    button.disabled = true;
    button.textContent = text(state.isZh, "刷新中...", "Refreshing...");
  }
  try {
    state.snapshot = await bridge.rpc("refreshIndex");
    state.loading = false;
    // 数据源和 Wrapper 也重新读一遍，否则刷新后还是旧的。
    resetCodeGen();
    resetWrappers();
    renderShell();
    showToast(text(state.isZh, "索引已刷新", "Index refreshed"));
  } catch (error) {
    showToast(errorMessage(error));
  } finally {
    const current = app.querySelector("#refresh");
    if (current) {
      current.disabled = false;
      current.textContent = text(state.isZh, "刷新索引", "Refresh");
    }
  }
}

applyHostTheme(window.openidea?.theme);
window.openidea?.onThemeChange?.((theme) => applyHostTheme(theme));
bridge.onPush((message) => {
  if (message.op === "init") applyInit(message);
});
renderShell();
if (bridge.hosted) {
  load();
  setInterval(followLocale, LOCALE_CHECK_MS);
  document.addEventListener("pointerenter", followLocale);
} else {
  state.snapshot = DEMO_SNAPSHOT;
  state.locale = "zh";
  state.isZh = true;
  state.loading = false;
  state.log.raw =
    "==>  Preparing: SELECT id, user_name FROM user WHERE status = ? AND id > ?\n" +
    "==> Parameters: ACTIVE(String), 10(Long)\n" +
    "<==      Total: 3";
  renderShell();
}
