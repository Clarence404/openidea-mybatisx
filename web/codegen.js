import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

const state = {
  loaded: false,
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
  settings: {
    mapperDir: "src/main/resources/mapper",
    basePackage: "com.example",
    author: "",
    useLombok: true,
    generateComments: true,
    entitySuffix: "",
    tablePrefix: "",
    logicDeleteColumn: "deleted",
  },
  files: [],
  activeFile: 0,
  busy: false,
  message: "",
};

export function renderCodeGen(root, appState) {
  if (!state.loaded && !state.loading) {
    loadOptions(root, appState);
  }
  const zh = appState.isZh;
  root.innerHTML = `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        ${sourceCard(zh)}
        ${settingsCard(zh)}
        ${columnsCard(zh)}
      </section>
      <section class="mb-pane">
        ${previewCard(zh)}
      </section>
    </div>
    ${state.error ? errorCard(zh) : ""}
  `;
  bind(root, appState);
}

async function loadOptions(root, appState) {
  state.loading = true;
  renderCodeGen(root, appState);
  try {
    const response = await bridge.rpc("codegenOptions");
    state.sources = response.sources || [];
    state.settings = { ...state.settings, ...(response.settings || {}) };
    state.loaded = true;
    state.error = "";
    if (state.sources.length) {
      state.sourceId = state.sources[0].sourceId;
      await loadSchemas(root, appState);
      return;
    }
  } catch (error) {
    state.error = errorMessage(error);
    state.needPermission = needsPermission(state.error);
    // 失败后也停止自动重试，避免错误状态下反复请求宿主；用户可点“重试”。
    state.loaded = true;
  } finally {
    state.loading = false;
    renderCodeGen(root, appState);
  }
}

async function loadSchemas(root, appState) {
  if (!state.sourceId) return;
  try {
    const response = await bridge.rpc("codegenSchemas", { sourceId: state.sourceId });
    state.schemas = response.schemas || [];
    state.schema = state.schemas[0] || "";
    state.tables = [];
    state.table = "";
    state.tableInfo = null;
    state.files = [];
    state.error = "";
    if (state.schema) await loadTables(root, appState);
  } catch (error) {
    state.error = errorMessage(error);
    state.needPermission = needsPermission(state.error);
  }
  state.loading = false;
  renderCodeGen(root, appState);
}

async function loadTables(root, appState) {
  if (!state.sourceId || !state.schema) return;
  try {
    const response = await bridge.rpc("codegenTables", {
      sourceId: state.sourceId,
      schema: state.schema,
    });
    state.tables = response.tables || [];
    state.table = state.tables[0]?.name || "";
    state.tableInfo = null;
    state.files = [];
    state.error = "";
    if (state.table) await loadTable(root, appState);
  } catch (error) {
    state.error = errorMessage(error);
    state.needPermission = needsPermission(state.error);
  }
  state.loading = false;
  renderCodeGen(root, appState);
}

async function loadTable(root, appState) {
  if (!state.sourceId || !state.schema || !state.table) return;
  try {
    const response = await bridge.rpc("codegenTable", {
      sourceId: state.sourceId,
      schema: state.schema,
      table: state.table,
    });
    state.tableInfo = response.schema || null;
    state.files = [];
    state.activeFile = 0;
    state.error = "";
  } catch (error) {
    state.error = errorMessage(error);
    state.needPermission = needsPermission(state.error);
  }
  state.loading = false;
  renderCodeGen(root, appState);
}

function sourceCard(zh) {
  return `
    <div class="mb-card">
      <strong>${text(zh, "数据源与表", "Data Source & Table")}</strong>
      <div class="mb-grid">
        <label class="mb-field">
          <span>${text(zh, "数据源", "Source")}</span>
          <select id="cg-source" class="mb-select">
            ${state.sources
              .map(
                (source) =>
                  `<option value="${escapeHtml(source.sourceId)}" ${source.sourceId === state.sourceId ? "selected" : ""}>${escapeHtml(source.name)} (${escapeHtml(source.driver)})</option>`,
              )
              .join("")}
          </select>
        </label>
        <label class="mb-field">
          <span>Schema</span>
          <select id="cg-schema" class="mb-select">
            ${state.schemas
              .map(
                (schema) =>
                  `<option value="${escapeHtml(schema)}" ${schema === state.schema ? "selected" : ""}>${escapeHtml(schema)}</option>`,
              )
              .join("")}
          </select>
        </label>
        <label class="mb-field mb-span-2">
          <span>${text(zh, "数据表", "Table")}</span>
          <select id="cg-table" class="mb-select">
            ${state.tables
              .map(
                (table) =>
                  `<option value="${escapeHtml(table.name)}" ${table.name === state.table ? "selected" : ""}>${escapeHtml(table.name)}${table.comment ? ` · ${escapeHtml(table.comment)}` : ""}</option>`,
              )
              .join("")}
          </select>
        </label>
      </div>
      ${state.loading ? `<div class="mb-empty">${text(zh, "正在读取数据源...", "Loading metadata...")}</div>` : ""}
      ${
        !state.sources.length && !state.loading
          ? `<div class="mb-empty">${text(
              zh,
              "没有已连接的数据源，请先在 Database 工具窗口连接。",
              "No connected source. Connect one in the Database tool window first.",
            )}</div>`
          : ""
      }
    </div>`;
}

function settingsCard(zh) {
  return `
    <div class="mb-card">
      <strong>${text(zh, "生成设置", "Generation Settings")}</strong>
      <div class="mb-grid">
        ${field("basePackage", text(zh, "基础包名", "Base package"), state.settings.basePackage)}
        ${field("mapperDir", text(zh, "Mapper XML 目录", "Mapper XML dir"), state.settings.mapperDir)}
        ${field("author", text(zh, "作者", "Author"), state.settings.author)}
        ${field("entitySuffix", text(zh, "实体后缀", "Entity suffix"), state.settings.entitySuffix)}
        ${field("tablePrefix", text(zh, "表前缀", "Table prefix"), state.settings.tablePrefix)}
        ${field("logicDeleteColumn", text(zh, "逻辑删除字段", "Logic delete column"), state.settings.logicDeleteColumn)}
      </div>
      <div class="mb-row">
        ${checkbox("useLombok", text(zh, "使用 Lombok", "Use Lombok"), state.settings.useLombok)}
        ${checkbox("generateComments", text(zh, "生成中文注释", "Generate comments"), state.settings.generateComments)}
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

function previewCard(zh) {
  const file = state.files[state.activeFile];
  return `
    <div class="mb-card mb-preview-card">
      <div class="mb-row mb-between">
        <strong>${text(zh, "生成预览", "Generation Preview")}</strong>
        <div class="mb-row">
          <button id="cg-preview" class="mb-btn" ${state.busy || !state.table ? "disabled" : ""}>${text(zh, "预览", "Preview")}</button>
          <button id="cg-generate" class="mb-btn primary" ${state.busy || !state.table ? "disabled" : ""}>${text(zh, "生成", "Generate")}</button>
        </div>
      </div>
      <div class="mb-empty">${text(
        zh,
        "生成时默认只创建缺失文件；已有实体会在确认后按字段增量追加，其他文件不会覆盖。",
        "Generation only creates missing files by default. Existing entities are merged field-by-field after confirmation; other files are never overwritten.",
      )}</div>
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
              <span class="mb-empty">${text(zh, "代码生成需要 database.schema 权限。", "Code generation needs database.schema.")}</span>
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

function needsPermission(message) {
  return /denied|permission|授权|权限|grant/i.test(String(message || ""));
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
      state.tableInfo = null;
      state.files = [];
      await loadSchemas(root, appState);
    };
  }
  if (schema) {
    schema.onchange = async () => {
      state.schema = schema.value;
      state.table = "";
      state.tableInfo = null;
      state.files = [];
      await loadTables(root, appState);
    };
  }
  if (table) {
    table.onchange = async () => {
      state.table = table.value;
      await loadTable(root, appState);
    };
  }
  root.querySelectorAll("[data-setting]").forEach((input) => {
    input.oninput = () => {
      const key = input.dataset.setting;
      state.settings[key] = input.type === "checkbox" ? input.checked : input.value;
    };
    if (input.type === "checkbox") {
      input.onchange = input.oninput;
    }
  });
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
  if (!state.table) return;
  state.busy = true;
  state.message = "";
  renderCodeGen(root, appState);
  try {
    const response = await bridge.rpc(write ? "generateCode" : "previewCode", {
      sourceId: state.sourceId,
      schema: state.schema,
      table: state.table,
      settings: state.settings,
      mergeEntity: true,
    });
    state.files = response.files || [];
    state.activeFile = Math.min(state.activeFile, Math.max(0, state.files.length - 1));
    state.error = "";
    state.needPermission = false;
    if (write) {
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
    state.error = errorMessage(error);
    state.needPermission = needsPermission(state.error);
    appState.toast(state.error);
  } finally {
    state.busy = false;
    renderCodeGen(root, appState);
  }
}
