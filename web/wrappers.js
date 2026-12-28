import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import {
  MAX_ROWS,
  currentSourceId,
  errorMessage,
  escapeHtml,
  hasSource,
  moreRowsHtml,
  redraw,
  resultHtml,
  sourceOptionsHtml,
  whileSame,
} from "./util.js";

const state = {
  // 每次刷新加一：刷新之前开始的分析，回复不能算数。
  version: 0,
  loaded: false,
  loading: false,
  chains: [],
  filter: "",
  selected: "",
  disabled: new Set(),
  result: null,
  rows: null,
  error: "",
  // 正在执行的链。
  busy: new Set(),
  sourceId: "",
};

export function resetWrappers() {
  state.version += 1;
  state.loaded = false;
}

function chainListHtml(zh) {
  const query = state.filter.trim().toLowerCase();
  const found = state.chains.filter((chain) => `${chain.path} ${chain.entity} ${chain.variable}`.toLowerCase().includes(query));
  const rows = found
    .slice(0, MAX_ROWS)
    .map(
      (chain) => `<button class="mb-tree-row ${chain.id === state.selected ? "active" : ""}" data-chain="${escapeHtml(chain.id)}">
        <span class="mb-kind">${escapeHtml(chain.kind)}</span>
        <span class="mb-tree-label">${escapeHtml(shortPath(chain.path))}:${chain.line + 1} · ${escapeHtml(chain.variable)}</span>
      </button>`,
    )
    .join("");
  return rows + moreRowsHtml(found.length, zh);
}

function currentChain() {
  return state.chains.find((chain) => chain.id === state.selected);
}

export function renderWrappers(root, appState) {
  const zh = appState.isZh;
  if (!state.loaded && !state.loading) {
    void loadChains(root, appState);
  }
  const current = currentChain();
  const sources = appState.snapshot.connectedSources || [];
  state.sourceId = currentSourceId(sources, state.sourceId);
  // 条件的值来自 Java 变量，这里只有 `?`，不能直接执行。
  const canRun =
    current?.kind === "select" && state.result?.sql && !state.result.params?.length && !state.result.skipped?.length;
  const busy = state.busy.has(state.selected);
  redraw(
    root,
    `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${text(zh, "Wrapper 链", "Wrapper Chains")}</strong>
            <button id="wr-reload" class="mb-btn" ${state.loading ? "disabled" : ""}>${text(zh, "重新分析", "Re-analyze")}</button>
          </div>
          <div class="mb-empty">${text(
            zh,
            "静态解析 LambdaQueryWrapper / QueryWrapper / LambdaUpdateWrapper / UpdateWrapper 链，不连接数据库。",
            "Statically parses LambdaQueryWrapper / QueryWrapper / LambdaUpdateWrapper / UpdateWrapper chains without a database.",
          )}</div>
          ${state.loading ? `<div class="mb-empty">${text(zh, "正在分析 Java 文件...", "Reading the Java files...")}</div>` : ""}
          ${state.error && !state.chains.length ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
          ${
            state.chains.length
              ? `<input id="wr-filter" class="mb-input" value="${escapeHtml(state.filter)}"
                   placeholder="${escapeHtml(text(zh, "过滤文件名、实体...", "Filter files, entities..."))}" />
                 <div id="wr-list" class="mb-statement-list">${chainListHtml(zh)}</div>`
              : state.loading
                ? ""
                : `<div class="mb-empty">${text(zh, "没有发现 MyBatis-Plus Wrapper 链。打开含 Wrapper 的 Java 文件后点击“重新分析”。", "No MyBatis-Plus wrapper chains found. Open a Java file using wrappers and re-analyze.")}</div>`
          }
        </div>
      </section>
      <section class="mb-pane">
        ${
          current
            ? `<div class="mb-card">
                <div class="mb-row mb-between">
                  <strong>${escapeHtml(current.variable)} · ${escapeHtml(current.wrapperType)}&lt;${escapeHtml(current.entity)}&gt;</strong>
                  <span class="mb-pill">${escapeHtml(current.kind.toUpperCase())}</span>
                </div>
                <div class="mb-empty">${escapeHtml(current.path)}:${current.line + 1}</div>
                ${
                  current.toggles.length
                    ? `<div class="mb-row">${current.toggles
                        .map(
                          (toggle) =>
                            `<label class="mb-pill"><input type="checkbox" data-toggle="${escapeHtml(toggle.id)}" ${state.disabled.has(toggle.id) ? "" : "checked"} /> ${escapeHtml(toggle.label)}</label>`,
                        )
                        .join("")}</div>`
                    : ""
                }
                <div class="mb-row">
                  ${
                    sources.length
                      ? `<select id="wr-source" class="mb-select">
                          ${sourceOptionsHtml(sources, state.sourceId, zh, (source) => source.name)}
                        </select>`
                      : ""
                  }
                  <button id="wr-copy" class="mb-btn" ${!state.result?.sql ? "disabled" : ""}>${text(zh, "复制 SQL", "Copy SQL")}</button>
                  <button id="wr-output" class="mb-btn" ${!state.result?.sql ? "disabled" : ""}>${text(zh, "输出到 Output", "Send to Output")}</button>
                  <button id="wr-run" class="mb-btn" ${!canRun || !hasSource(state.sourceId) || busy ? "disabled" : ""} title="${escapeHtml(text(zh, "没有参数、条件都认得出来的 SELECT 才能直接执行；别的请复制后补全", "Only a complete SELECT without ? can run; copy the others and fill in the rest"))}">${busy ? text(zh, "执行中...", "Running...") : text(zh, "执行", "Run")}</button>
                </div>
                ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
                ${state.result?.sql ? `<pre class="mb-code mb-sql-result">${escapeHtml(state.result.sql)}</pre>` : ""}
                ${warningsHtml(state.result, zh)}
                ${paramsHtml(state.result, zh)}
                ${skippedHtml(state.result, zh)}
                ${state.rows ? resultHtml(state.rows, zh) : ""}
              </div>`
            : `<div class="mb-empty">${text(zh, "选择一条 Wrapper 链查看还原后的 SQL。", "Select a wrapper chain to see the rendered SQL.")}</div>`
        }
      </section>
    </div>
  `,
  );
  const reload = root.querySelector("#wr-reload");
  if (reload) reload.onclick = () => loadChains(root, appState);
  const list = root.querySelector("#wr-list");
  if (list) {
    list.onclick = (event) => {
      const button = event.target.closest("[data-chain]");
      if (!button) return;
      state.selected = button.dataset.chain;
      state.disabled = new Set();
      state.result = null;
      void refreshResult(root, appState);
    };
  }
  const filter = root.querySelector("#wr-filter");
  if (filter) {
    filter.oninput = () => {
      state.filter = filter.value;
      list.innerHTML = chainListHtml(zh);
    };
  }
  root.querySelectorAll("[data-toggle]").forEach((checkbox) => {
    checkbox.onchange = () => {
      if (checkbox.checked) state.disabled.delete(checkbox.dataset.toggle);
      else state.disabled.add(checkbox.dataset.toggle);
      void refreshResult(root, appState);
    };
  });
  const copy = root.querySelector("#wr-copy");
  const sourceSelect = root.querySelector("#wr-source");
  if (sourceSelect) {
    sourceSelect.onchange = () => {
      state.sourceId = sourceSelect.value;
      // 查询结果是上一个数据源的。
      state.rows = null;
      renderWrappers(root, appState);
    };
  }
  if (copy) {
    copy.onclick = async () => {
      try {
        await bridge.rpc("copyText", { text: state.result?.sql || "" });
        appState.toast(text(zh, "已复制 SQL", "SQL copied"));
      } catch (error) {
        appState.toast(errorMessage(error));
      }
    };
  }
  const output = root.querySelector("#wr-output");
  if (output) {
    output.onclick = async () => {
      try {
        await bridge.rpc("sendToOutput", {
          channel: "MyBatisX Wrapper SQL",
          text: `${state.result?.sql};`,
          clear: false,
        });
        appState.toast(text(zh, "已输出到 Output", "Sent to Output"));
      } catch (error) {
        appState.toast(errorMessage(error));
      }
    };
  }
  const run = root.querySelector("#wr-run");
  if (run) run.onclick = () => execute(root, appState);
}

async function execute(root, appState) {
  const { selected } = state;
  if (!hasSource(state.sourceId) || currentChain()?.kind !== "select" || state.busy.has(selected)) return;
  // 回复到了，用户可能已经在看别的链：不能把这条的结果放到那条下面。
  const same = whileSame(() => [state.selected, state.sourceId, state.result?.sql]);
  state.busy.add(selected);
  state.rows = null;
  state.error = "";
  renderWrappers(root, appState);
  try {
    const rows = await bridge.rpc("executeSql", {
      sourceId: state.sourceId,
      sql: state.result.sql,
      maxRows: 100,
    });
    if (same()) state.rows = rows;
  } catch (error) {
    if (same()) state.error = errorMessage(error);
  } finally {
    state.busy.delete(selected);
    renderWrappers(root, appState);
  }
}

async function loadChains(root, appState) {
  state.loading = true;
  renderWrappers(root, appState);
  const same = whileSame(() => state.version);
  try {
    const response = await bridge.rpc("wrapperChains", {});
    if (same()) {
      state.loaded = true;
      state.chains = response.chains || [];
      state.result = null;
      state.error = "";
      if (!currentChain()) {
        state.selected = state.chains[0]?.id || "";
        state.disabled = new Set();
      }
    }
  } catch (error) {
    if (same()) {
      state.loaded = true;
      state.error = errorMessage(error);
      appState.toast(state.error);
    }
  }
  state.loading = false;
  // 等待期间刷新过：重画时会再分析一次。
  if (state.loaded && currentChain() && !state.error) void refreshResult(root, appState);
  else renderWrappers(root, appState);
}

async function refreshResult(root, appState) {
  const chain = currentChain();
  if (!chain) return;
  const same = whileSame(() => [state.version, state.selected, [...state.disabled]]);
  state.rows = null;
  state.error = "";
  renderWrappers(root, appState);
  try {
    const result = await bridge.rpc("renderWrapper", { chain, disabled: [...state.disabled] });
    if (!same()) return;
    state.result = result;
  } catch (error) {
    if (!same()) return;
    state.error = errorMessage(error);
    state.result = null;
  }
  renderWrappers(root, appState);
}

function shortPath(path) {
  const parts = String(path || "").split("/");
  return parts.length <= 2 ? path : `${parts[parts.length - 2]}/${parts[parts.length - 1]}`;
}

function warningsHtml(result, zh) {
  const warnings = result?.warnings || [];
  if (!warnings.length) return "";
  return `<div class="mb-error-box">${warnings.map((warning) => escapeHtml(warning)).join("<br>")}</div>`;
}

function skippedHtml(result, zh) {
  const skipped = result?.skipped || [];
  if (!skipped.length) return "";
  return `<div class="mb-empty">${text(zh, "未识别方法（未计入 SQL）", "Unrecognized methods (skipped)")}: ${skipped.map(escapeHtml).join(", ")}</div>`;
}

function paramsHtml(result, zh) {
  const params = result?.params || [];
  if (!params.length) return "";
  return `
    <div class="mb-table-wrap">
      <table class="mb-table">
        <thead><tr><th>#</th><th>${text(zh, "列", "Column")}</th><th>${text(zh, "来源表达式", "Source")}</th><th>${text(zh, "说明", "Note")}</th></tr></thead>
        <tbody>
          ${params
            .map(
              (param) =>
                `<tr><td>${param.index}</td><td>${escapeHtml(param.column)}</td><td><code>${escapeHtml(param.source)}</code></td><td>${escapeHtml(param.note || "")}</td></tr>`,
            )
            .join("")}
        </tbody>
      </table>
    </div>`;
}
