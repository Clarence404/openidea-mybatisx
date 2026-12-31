import { bridge } from "./bridge.js";
import { bindCombo, comboHtml } from "./combo.js";
import { text } from "./i18n.js";
import { currentSourceId, deniedCapability, errorMessage, escapeHtml, redraw, sourceOptionsHtml, whileSame } from "./util.js";

const DEFAULTS = {
  moduleDir: "",
  mapperDir: "src/main/resources/mapper",
  basePackage: "com.example",
  entityPackage: "entity",
  mapperPackage: "mapper",
  author: "",
  useLombok: true,
  generateComments: true,
  entitySuffix: "",
  tablePrefix: "",
  logicDeleteColumn: "deleted",
};

const state = {
  // 每次刷新加一：刷新之前发出的读取，回复不能算数。
  version: 0,
  loaded: false,
  settingsLoaded: false,
  module: "",
  loading: false,
  error: "",
  needPermission: false,
  sources: [],
  sourceId: "",
  schemas: [],
  schema: "",
  tables: [],
  table: "",
  tableInfo: null,
  settings: { ...DEFAULTS },
  files: [],
  // 现在的预览是按哪个请求生成的，见 previewed()。
  previewedFor: "",
  activeFile: 0,
  busy: false,
  connecting: false,
};

export function resetCodeGen() {
  state.version += 1;
  state.loaded = false;
  state.error = "";
}

function request() {
  return {
    sourceId: state.sourceId,
    schema: state.schema,
    table: state.table,
    settings: state.settings,
    mergeEntity: true,
  };
}

// 换了表或改了设置，之前的预览就不算数，不能按没看过的内容写文件。
function previewed() {
  return state.files.length > 0 && state.previewedFor === JSON.stringify(request());
}

function clearPreview() {
  state.files = [];
  state.previewedFor = "";
  state.activeFile = 0;
}

// 看一个模块用什么包名，读这么多个 Mapper 就够了。
const SAMPLE = 300;
async function readModule(appState, item) {
  await appState.reader?.first(item.paths.slice(0, SAMPLE));
  return projectModules(appState.snapshot).find((module) => module.dir === item.dir) || item;
}

// 从已有的 Mapper 看出每个模块的包名、实体和 Mapper 的子包、XML 目录，选模块时一起填好。
let modulesOf = null;
// 内容是陆续读到的，读到更多就重新看一遍。
let modulesAt = 0;
let modules = [];
function projectModules(snapshot) {
  if (modulesOf === snapshot && modulesAt === snapshot.revision) return modules;
  modulesOf = snapshot;
  modulesAt = snapshot.revision;
  const root = String(snapshot.root || "").replaceAll("\\", "/").replace(/\/$/, "");
  const relative = (path) => {
    const full = String(path || "").replaceAll("\\", "/");
    return full.startsWith(`${root}/`) ? full.slice(root.length + 1) : full;
  };
  const xmls = new Map((snapshot.xmlMappers || []).map((xml) => [xml.namespace, relative(xml.path)]));
  const found = new Map();
  for (const mapper of snapshot.mappers || []) {
    const path = relative(mapper.path);
    const at = `/${path}`.indexOf("/src/main/java/");
    if (at < 0) continue;
    const dir = path.slice(0, Math.max(0, at - 1));
    const item = found.get(dir) || { dir, paths: [], packages: new Map(), entities: [], xmlDirs: new Map() };
    found.set(dir, item);
    item.paths.push(mapper.path);
    const name = mapper.fqn.slice(0, mapper.fqn.lastIndexOf("."));
    item.packages.set(name, (item.packages.get(name) || 0) + 1);
    if (mapper.entityPackage) item.entities.push([name, mapper.entityPackage]);
    const xml = xmls.get(mapper.fqn);
    if (xml && (!dir || xml.startsWith(`${dir}/`))) {
      const xmlDir = xml.slice(dir ? dir.length + 1 : 0, xml.lastIndexOf("/"));
      item.xmlDirs.set(xmlDir, (item.xmlDirs.get(xmlDir) || 0) + 1);
    }
  }
  const most = (counts) => [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] || "";
  modules = [...found.values()]
    .map((item) => {
      const name = most(item.packages);
      const cut = name.search(/\.(dao|mapper|mappers|repository)(\.|$)/);
      const at = cut < 0 ? name.lastIndexOf(".") : cut;
      const basePackage = name.slice(0, Math.max(0, at));
      // 公共模块里的实体（`common.core.domain`）不在基础包下，新实体不放那里。
      const entities = new Map();
      for (const [from, entity] of item.entities) {
        if (from !== name || !entity.startsWith(`${basePackage}.`)) continue;
        const sub = entity.slice(basePackage.length + 1);
        entities.set(sub, (entities.get(sub) || 0) + 1);
      }
      return {
        dir: item.dir,
        paths: item.paths,
        basePackage,
        entityPackage: most(entities),
        mapperPackage: name.slice(at + 1),
        mapperDir: most(item.xmlDirs),
      };
    })
    .sort((a, b) => a.dir.localeCompare(b.dir));
  return modules;
}

function useModule(item) {
  state.settings.moduleDir = item.dir;
  state.settings.basePackage = item.basePackage || state.settings.basePackage;
  state.settings.entityPackage = item.entityPackage || DEFAULTS.entityPackage;
  state.settings.mapperPackage = item.mapperPackage || DEFAULTS.mapperPackage;
  state.settings.mapperDir = item.mapperDir || DEFAULTS.mapperDir;
}

// 只有一个模块（根目录，或 backend/ 这样的子目录）时没有别的可选，直接填好；在设置里改过的值不动。
async function useOnlyModule(appState) {
  const all = projectModules(appState.snapshot);
  if (all.length !== 1 || state.settings.moduleDir.trim()) return;
  const item = await readModule(appState, all[0]);
  const before = { ...state.settings };
  useModule(item);
  for (const key of ["basePackage", "entityPackage", "mapperPackage", "mapperDir"]) {
    if (before[key] !== DEFAULTS[key]) state.settings[key] = before[key];
  }
}

// Mapper 都在子目录里却没填模块时，文件会生成到根目录，这里拦住。
function missingModule(appState) {
  const all = projectModules(appState.snapshot);
  return all.length > 0 && !state.settings.moduleDir.trim() && !all.some((item) => item.dir === "");
}

export function renderCodeGen(root, appState) {
  if (!state.loaded && !state.loading) {
    loadOptions(root, appState);
  }
  const zh = appState.isZh;
  redraw(
    root,
    `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        ${state.error ? errorCard(zh) : ""}
        ${sourceCard(zh)}
        ${settingsCard(zh, appState)}
        ${columnsCard(zh)}
      </section>
      <section class="mb-pane">
        ${previewCard(zh, appState)}
      </section>
    </div>
  `,
  );
  bind(root, appState);
  // 读到新的模块时才重画，不打断正在填的表单。
  const dirs = () => projectModules(appState.snapshot).map((item) => item.dir).join("\n");
  const drawn = dirs();
  appState.onProgress?.("codegen", () => {
    if (dirs() !== drawn) renderCodeGen(root, appState);
  });
}

async function loadOptions(root, appState) {
  state.loading = true;
  renderCodeGen(root, appState);
  const same = whileSame(() => state.version);
  try {
    const response = await bridge.rpc("codegenOptions");
    // 等待期间刷新过：重画时会再读一次。
    if (!same()) return finish(root, appState);
    state.sources = response.sources || [];
    // 只在第一次读默认值，连接或刷新后保留已经填好的内容。
    if (!state.settingsLoaded) {
      state.settings = { ...state.settings, ...(response.settings || {}) };
      state.settingsLoaded = true;
      await useOnlyModule(appState);
      if (!same()) return finish(root, appState);
    }
    state.loaded = true;
    state.error = "";
    state.sourceId = currentSourceId(state.sources, state.sourceId);
  } catch (error) {
    // 失败后也停止自动重试，避免错误状态下反复请求宿主；用户可点“重试”。
    if (same()) {
      state.loaded = true;
      setError(error);
    }
    return finish(root, appState);
  }
  await loadSchemas(root, appState);
}

function setError(error) {
  state.error = errorMessage(error);
  state.needPermission = Boolean(deniedCapability(error.message));
}

function finish(root, appState) {
  state.loading = false;
  renderCodeGen(root, appState);
}

function currentSource() {
  return state.sources.find((source) => source.sourceId === state.sourceId);
}

// 宿主只允许插件连接它自己建的数据源（运行 SQL 时创建，名称带这个前缀）。
function ownSource(source) {
  return source.name.startsWith("MyBatisX / ");
}

async function connectSource(root, appState) {
  const source = currentSource();
  if (!source) return;
  state.connecting = true;
  state.error = "";
  renderCodeGen(root, appState);
  const same = whileSame(() => state.sourceId);
  try {
    const response = await bridge.rpc("codegenConnect", { name: source.name });
    state.connecting = false;
    // 等待期间换成了别的数据源，就不再切回来；重新读一遍，让它显示为已连接。
    if (same()) state.sourceId = response.sourceId;
    await loadOptions(root, appState);
  } catch (error) {
    state.connecting = false;
    if (same()) setError(error);
    renderCodeGen(root, appState);
  }
}

async function loadSchemas(root, appState) {
  state.schemas = [];
  state.tables = [];
  state.tableInfo = null;
  clearPreview();
  // 没连接时读不了表结构：不请求，由页面提示连接。
  if (!currentSource()?.connected) return finish(root, appState);
  state.loading = true;
  renderCodeGen(root, appState);
  const same = whileSame(() => state.sourceId);
  try {
    const response = await bridge.rpc("codegenSchemas", { sourceId: state.sourceId });
    if (!same()) return;
    state.schemas = response.schemas || [];
    state.error = "";
  } catch (error) {
    if (!same()) return;
    setError(error);
    return finish(root, appState);
  }
  // 刷新后保留原来选的；第一次优先 public。
  if (!state.schemas.includes(state.schema)) {
    state.schema = state.schemas.includes("public") ? "public" : state.schemas[0] || "";
    state.table = "";
  }
  await loadTables(root, appState);
}

async function loadTables(root, appState) {
  state.tables = [];
  state.tableInfo = null;
  clearPreview();
  if (!state.schema) return finish(root, appState);
  state.loading = true;
  renderCodeGen(root, appState);
  const same = whileSame(() => [state.sourceId, state.schema]);
  try {
    const response = await bridge.rpc("codegenTables", { sourceId: state.sourceId, schema: state.schema });
    if (!same()) return;
    state.tables = response.tables || [];
    state.error = "";
  } catch (error) {
    if (!same()) return;
    setError(error);
    return finish(root, appState);
  }
  // 不替用户选表：自动选中第一张，容易没留意就生成了它。
  if (!state.tables.some((table) => table.name === state.table)) state.table = "";
  await loadTable(root, appState);
}

async function loadTable(root, appState) {
  state.tableInfo = null;
  clearPreview();
  if (!state.table) return finish(root, appState);
  state.loading = true;
  renderCodeGen(root, appState);
  const same = whileSame(() => [state.sourceId, state.schema, state.table]);
  try {
    const response = await bridge.rpc("codegenTable", {
      sourceId: state.sourceId,
      schema: state.schema,
      table: state.table,
    });
    if (!same()) return;
    state.tableInfo = response.schema || null;
    state.error = "";
  } catch (error) {
    if (!same()) return;
    setError(error);
  }
  finish(root, appState);
}

function sourceCard(zh) {
  return `
    <div class="mb-card">
      <strong>${text(zh, "数据源与表", "Data Source & Table")}</strong>
      <div class="mb-grid">
        <label class="mb-field mb-span-2">
          <span>${text(zh, "数据源", "Source")}</span>
          <select id="cg-source" class="mb-select" ${state.sources.length ? "" : "disabled"}>
            ${sourceOptionsHtml(state.sources, state.sourceId, zh, (source) => `${source.name} (${source.driver})`)}
          </select>
        </label>
        <label class="mb-field mb-span-2">
          <span>Schema</span>
          ${comboHtml("cg-schema", state.schema, text(zh, "输入搜索", "Type to search"), !state.schemas.length)}
        </label>
        <label class="mb-field mb-span-2">
          <span>${text(zh, "数据表", "Table")}${state.tables.length ? ` (${state.tables.length})` : ""}</span>
          ${comboHtml("cg-table", state.table, text(zh, "选择数据表，可输入表名或注释搜索", "Choose a table. Type a name or comment to search"), !state.tables.length)}
        </label>
      </div>
      ${connectNotice(zh)}
      ${state.loading ? `<div class="mb-empty">${text(zh, "正在读取数据源...", "Loading metadata...")}</div>` : ""}
      ${
        !state.sources.length && !state.loading && !state.error
          ? `<div class="mb-empty">${text(
              zh,
              "项目配置文件里没有找到数据源（不读取生产配置）。可以在 Database 工具窗口连接一个，再点刷新索引。",
              "No data source was found in the project's configuration (production is never read). Connect one in the Database tool window, then refresh.",
            )}</div>`
          : ""
      }
    </div>`;
}

function connectNotice(zh) {
  const source = currentSource();
  if (!source || source.connected || state.loading) return "";
  if (state.connecting) {
    return `<div class="mb-empty">${text(zh, "正在连接...", "Connecting...")}</div>`;
  }
  if (ownSource(source)) {
    return `<div class="mb-row">
        <button id="cg-connect" class="mb-btn primary">${text(zh, "连接", "Connect")}</button>
        <span class="mb-empty">${text(zh, "这个数据源还没连接，连接后才能读取表。", "Not connected yet. Connect to read its tables.")}</span>
      </div>`;
  }
  return `<div class="mb-row">
      <button id="cg-reload" class="mb-btn">${text(zh, "重新读取", "Reload")}</button>
      <span class="mb-empty">${text(
        zh,
        "请先在右侧 Database 工具窗口连接它，再点重新读取。",
        "Connect it in the Database tool window, then reload.",
      )}</span>
    </div>`;
}

function settingsCard(zh, appState) {
  const all = projectModules(appState.snapshot);
  return `
    <div class="mb-card">
      <strong>${text(zh, "生成设置", "Generation Settings")}</strong>
      <div class="mb-grid">
        ${
          all.length > 1
            ? `<label class="mb-field mb-span-2">
                <span>${text(zh, "模块（选择后按已有的 Mapper 填好下面几项）", "Module (fills in the fields below from its mappers)")}</span>
                <select id="cg-module" class="mb-select">
                  <option value="">${text(zh, "请选择模块", "Choose a module")}</option>
                  ${all
                    .map(
                      (item, index) =>
                        `<option value="${index}" ${item.dir === state.settings.moduleDir ? "selected" : ""}>${escapeHtml(item.dir || "/")}</option>`,
                    )
                    .join("")}
                </select>
              </label>`
            : ""
        }
        ${field("moduleDir", text(zh, "模块目录（多模块项目必填）", "Module directory"), state.settings.moduleDir)}
        ${field("basePackage", text(zh, "基础包名", "Base package"), state.settings.basePackage)}
        ${field("entityPackage", text(zh, "实体子包", "Entity package"), state.settings.entityPackage)}
        ${field("mapperPackage", text(zh, "Mapper 子包", "Mapper package"), state.settings.mapperPackage)}
        ${field("mapperDir", text(zh, "Mapper XML 目录", "Mapper XML dir"), state.settings.mapperDir)}
        ${field("author", text(zh, "作者", "Author"), state.settings.author)}
        ${field("entitySuffix", text(zh, "实体后缀", "Entity suffix"), state.settings.entitySuffix)}
        ${field("tablePrefix", text(zh, "表前缀", "Table prefix"), state.settings.tablePrefix)}
        ${field("logicDeleteColumn", text(zh, "逻辑删除字段", "Logic delete column"), state.settings.logicDeleteColumn)}
      </div>
      <div class="mb-row">
        ${checkbox("useLombok", text(zh, "使用 Lombok", "Use Lombok"), state.settings.useLombok)}
        ${checkbox("generateComments", text(zh, "生成注释", "Generate comments"), state.settings.generateComments)}
      </div>
    </div>`;
}

function columnsCard(zh) {
  const columns = state.tableInfo?.columns || [];
  return `
    <div class="mb-card">
      <div class="mb-row mb-between">
        <strong>${text(zh, "表结构", "Table Columns")}</strong>
        <span class="mb-pill">${columns.length} ${text(zh, "列", "columns")}</span>
      </div>
      ${
        columns.length
          ? `<div class="mb-table-wrap">
              <table class="mb-table">
                <thead><tr>
                  <th>${text(zh, "列名", "Column")}</th>
                  <th>${text(zh, "类型", "Type")}</th>
                  <th>PK</th>
                  <th>${text(zh, "注释", "Comment")}</th>
                </tr></thead>
                <tbody>
                  ${columns
                    .map(
                      (column) => `<tr>
                        <td>${escapeHtml(column.name)}</td>
                        <td>${escapeHtml(column.dataType)}</td>
                        <td>${column.primaryKey ? "●" : ""}</td>
                        <td>${escapeHtml(column.comment || "")}</td>
                      </tr>`,
                    )
                    .join("")}
                </tbody>
              </table>
            </div>`
          : `<div class="mb-empty">${text(zh, "选择数据表后显示字段。", "Choose a table to inspect columns.")}</div>`
      }
    </div>`;
}

function previewCard(zh, appState) {
  const noModule = missingModule(appState);
  const merges = previewed() && state.files.some((item) => item.status === "merge");
  const file = state.files[state.activeFile];
  return `
    <div class="mb-card mb-preview-card">
      <div class="mb-row mb-between">
        <strong>${text(zh, "生成预览", "Generation Preview")}</strong>
        <div class="mb-row">
          <button id="cg-preview" class="mb-btn" ${state.busy || !state.table || noModule ? "disabled" : ""}>${text(zh, "预览", "Preview")}</button>
          <button id="cg-generate" class="mb-btn primary" ${state.busy || noModule || !previewed() ? "disabled" : ""} title="${escapeHtml(text(zh, "先预览再生成", "Preview first"))}">${text(zh, "生成", "Generate")}</button>
        </div>
      </div>
      <div class="mb-empty">${text(
        zh,
        "先预览，再生成。只创建缺少的文件；已有的实体（在别的包里也算）只补上缺的字段，其他已有文件不动。",
        "Preview, then generate. Only missing files are created; an existing entity, in whatever package, only gets the fields it lacks, and other existing files are left alone.",
      )}</div>
      ${noModule ? `<div class="mb-notice">${escapeHtml(moduleNotice(zh, appState))}</div>` : ""}
      ${merges ? `<div class="mb-notice">${text(zh, "已有实体，点「生成」会往里面补字段，请先看清楚预览。", "The entity exists: Generate adds the missing fields to it. Check the preview first.")}</div>` : ""}
      ${
        state.files.length
          ? `<div class="mb-detail-tabs">
              ${state.files
                .map(
                  (item, index) =>
                    `<button class="mb-detail-tab ${index === state.activeFile ? "active" : ""}" data-file="${index}">${escapeHtml(item.kind)} <span class="mb-status ${escapeHtml(item.status)}">${statusLabel(item.status, zh)}</span></button>`,
                )
                .join("")}
            </div>
            <div class="mb-file-path">${escapeHtml(file.path)}</div>
            <pre class="mb-code mb-preview-code">${escapeHtml(file.content)}</pre>`
          : `<div class="mb-empty">${text(zh, "点击预览查看将要写入的文件。", "Preview to see the files that will be written.")}</div>`
      }
    </div>`;
}

function moduleNotice(zh, appState) {
  const all = projectModules(appState.snapshot);
  if (all.length > 1) return text(zh, "这是多模块项目，请先选择模块。", "This project has several modules. Choose one first.");
  return text(zh, `请填写模块目录，已有的 Mapper 在 ${all[0].dir} 下。`, `Fill in the module directory. The existing mappers are in ${all[0].dir}.`);
}

function errorCard(zh) {
  return `
    <div class="mb-card mb-error-box">
      <strong>${text(zh, "读取失败", "Load failed")}</strong>
      <div>${escapeHtml(state.error)}</div>
      ${
        state.needPermission
          ? `<div class="mb-row">
              <button id="cg-permissions" class="mb-btn primary">${text(zh, "打开权限设置", "Open Permissions")}</button>
              <button id="cg-retry" class="mb-btn">${text(zh, "重试", "Retry")}</button>
            </div>`
          : `<div class="mb-row"><button id="cg-retry" class="mb-btn">${text(zh, "重试", "Retry")}</button></div>`
      }
    </div>`;
}

function field(key, label, value) {
  return `<label class="mb-field">
    <span>${escapeHtml(label)}</span>
    <input class="mb-input" data-setting="${key}" value="${escapeHtml(value || "")}" />
  </label>`;
}

function checkbox(key, label, checked) {
  return `<label class="mb-check"><input type="checkbox" data-setting="${key}" ${checked ? "checked" : ""}/> ${escapeHtml(label)}</label>`;
}

function statusLabel(status, zh) {
  if (status === "new") return text(zh, "新建", "new");
  if (status === "merge") return text(zh, "可合并", "merge");
  return text(zh, "已存在", "exists");
}

function bind(root, appState) {
  const source = root.querySelector("#cg-source");
  const schema = root.querySelector("#cg-schema");
  const table = root.querySelector("#cg-table");
  if (source) {
    source.onchange = async () => {
      state.sourceId = source.value;
      state.schema = "";
      state.table = "";
      state.error = "";
      await loadSchemas(root, appState);
    };
  }
  const zh = appState.isZh;
  bindCombo(schema, state.schemas.map((name) => ({ value: name })), state.schema, zh, async (value) => {
    state.schema = value;
    state.table = "";
    await loadTables(root, appState);
  });
  const tables = state.tables.map((item) => ({ value: item.name, detail: item.comment }));
  bindCombo(table, tables, state.table, zh, async (value) => {
    state.table = value;
    await loadTable(root, appState);
  });
  root.querySelectorAll("[data-setting]").forEach((input) => {
    input.oninput = () => {
      const key = input.dataset.setting;
      state.settings[key] = input.type === "checkbox" ? input.checked : input.value;
      const noModule = missingModule(appState);
      const generate = root.querySelector("#cg-generate");
      if (generate) generate.disabled = state.busy || noModule || !previewed();
      const preview = root.querySelector("#cg-preview");
      if (preview) preview.disabled = state.busy || !state.table || noModule;
    };
    if (input.type === "checkbox") {
      input.onchange = input.oninput;
    }
  });
  const module = root.querySelector("#cg-module");
  if (module) {
    module.onchange = async () => {
      const item = projectModules(appState.snapshot)[Number(module.value)];
      if (module.value === "" || !item) return;
      const same = whileSame(() => [state.version, state.settings]);
      const read = await readModule(appState, item);
      // 等待期间又改了设置，就不覆盖。
      if (!same()) return;
      useModule(read);
      clearPreview();
      renderCodeGen(root, appState);
    };
  }
  const preview = root.querySelector("#cg-preview");
  if (preview) preview.onclick = () => runPreview(root, appState, false);
  const generate = root.querySelector("#cg-generate");
  if (generate) generate.onclick = () => runPreview(root, appState, true);
  const permission = root.querySelector("#cg-permissions");
  if (permission) {
    permission.onclick = async () => {
      try {
        await bridge.rpc("openPermissions");
      } catch (error) {
        appState.toast(errorMessage(error));
      }
    };
  }
  const connect = root.querySelector("#cg-connect");
  if (connect) connect.onclick = () => connectSource(root, appState);
  const reload = root.querySelector("#cg-reload");
  if (reload) reload.onclick = () => loadOptions(root, appState);
  const retry = root.querySelector("#cg-retry");
  if (retry) {
    retry.onclick = () => {
      state.loaded = false;
      state.error = "";
      state.needPermission = false;
      loadOptions(root, appState);
    };
  }
  root.querySelectorAll("[data-file]").forEach((button) => {
    button.onclick = () => {
      state.activeFile = Number(button.dataset.file);
      renderCodeGen(root, appState);
    };
  });
}

async function runPreview(root, appState, write) {
  if (!state.table || state.busy) return;
  const sent = JSON.stringify(request());
  const same = whileSame(request);
  state.busy = true;
  state.error = "";
  renderCodeGen(root, appState);
  try {
    const response = await bridge.rpc(write ? "generateCode" : "previewCode", request());
    if (same()) {
      state.files = response.files || [];
      state.previewedFor = sent;
      state.activeFile = Math.min(state.activeFile, Math.max(0, state.files.length - 1));
    } else if (!write) {
      appState.toast(text(appState.isZh, "表或设置已经改了，请重新预览", "The table or settings changed. Preview again"));
    }
    if (write) {
      // 文件已经写了，预览里的“新建”不再成立，再生成要重新预览。
      state.previewedFor = "";
      const created = (response.results || []).filter((item) => item.action === "created").length;
      const merged = (response.results || []).filter((item) => item.action === "merged").length;
      appState.toast(
        text(
          appState.isZh,
          `已生成 ${created} 个文件，合并 ${merged} 个实体`,
          `Created ${created} files, merged ${merged} entities`,
        ),
      );
    }
  } catch (error) {
    if (same() || write) {
      setError(error);
      appState.toast(state.error);
    }
  } finally {
    state.busy = false;
    renderCodeGen(root, appState);
  }
}
