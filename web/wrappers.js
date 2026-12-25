import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

const state = {
  loaded: false,
  chains: [],
  filter: "",
  files: [],
  selected: "",
  disabled: new Set(),
  result: null,
  error: "",
  busy: false,
  sourceId: "",
};

export function resetWrappers() {
  state.loaded = false;
}

function chainListHtml() {
  const query = state.filter.trim().toLowerCase();
  return state.chains
    .filter((chain) => `${chain.path} ${chain.entity} ${chain.variable}`.toLowerCase().includes(query))
    .map(
      (chain) => `<button class="mb-tree-row ${chain.id === state.selected ? "active" : ""}" data-chain="${escapeHtml(chain.id)}">
        <span class="mb-kind">${escapeHtml(chain.kind)}</span>
        <span class="mb-tree-label">${escapeHtml(shortPath(chain.path))}:${chain.line + 1} · ${escapeHtml(chain.variable)}</span>
      </button>`,
    )
    .join("");
}

export async function renderWrappers(root, appState) {
  const zh = appState.isZh;
  if (!state.loaded) {
    await loadChains(root, appState);
    return;
  }
  const current = state.chains.find((chain) => chain.id === state.selected) || state.chains[0];
  if (current && current.id !== state.selected) {
    state.selected = current.id;
    state.disabled = new Set();
    state.result = null;
    await refreshResult(current);
  }
  const sources = appState.snapshot.connectedSources || [];
  if (!state.sourceId && sources.length) state.sourceId = sources[0].sourceId;
  // 条件的值来自 Java 变量，这里只有 `?`，不能直接执行。
  const canRun = current && current.kind === "select" && state.result?.sql && !state.result.params?.length;
  root.innerHTML = `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${text(zh, "Wrapper 链", "Wrapper Chains")}</strong>
            <button id="wr-reload" class="mb-btn">${text(zh, "重新分析", "Re-analyze")}</button>
          </div>
          <div class="mb-empty">${text(
            zh,
            "静态解析 LambdaQueryWrapper / QueryWrapper / LambdaUpdateWrapper / UpdateWrapper 链，不连接数据库。",
            "Statically parses LambdaQueryWrapper / QueryWrapper / LambdaUpdateWrapper / UpdateWrapper chains without a database.",
          )}</div>
          ${state.error && !state.chains.length ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
          ${
            state.chains.length
              ? `<input id="wr-filter" class="mb-input" value="${escapeHtml(state.filter)}"
                   placeholder="${escapeHtml(text(zh, "过滤文件名、实体...", "Filter files, entities..."))}" />
                 <div id="wr-list" class="mb-statement-list">${chainListHtml()}</div>`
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
                          ${sources
                            .map(
                              (source) =>
                                `<option value="${escapeHtml(source.sourceId)}" ${source.sourceId === state.sourceId ? "selected" : ""}>${escapeHtml(source.name)}</option>`,
                            )
                            .join("")}
                        </select>`
                      : ""
                  }
                  <button id="wr-copy" class="mb-btn" ${!state.result?.sql ? "disabled" : ""}>${text(zh, "复制 SQL", "Copy SQL")}</button>
                  <button id="wr-output" class="mb-btn" ${!state.result?.sql ? "disabled" : ""}>Output</button>
                  <button id="wr-run" class="mb-btn" ${!canRun || !state.sourceId ? "disabled" : ""} title="${escapeHtml(text(zh, "没有参数的 SELECT 才能直接执行；带 ? 的请复制后填值", "Only a SELECT without ? can run; copy the others and fill in the values"))}">${text(zh, "执行", "Run")}</button>
                </div>
                ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
                ${state.result?.sql ? `<pre class="mb-code mb-sql-result">${escapeHtml(state.result.sql)}</pre>` : ""}
                ${warningsHtml(state.result, zh)}
                ${paramsHtml(state.result, zh)}
                ${skippedHtml(state.result, zh)}
                ${state.result?.rows ? rowsHtml(state.result) : ""}
              </div>`
            : `<div class="mb-empty">${text(zh, "选择一条 Wrapper 链查看还原后的 SQL。", "Select a wrapper chain to see the rendered SQL.")}</div>`
        }
      </section>
    </div>
  `;
  const reload = root.querySelector("#wr-reload");
  if (reload) {
    reload.onclick = async () => {
      state.loaded = false;
      await loadChains(root, appState);
    };
  }
  const list = root.querySelector("#wr-list");
  if (list) {
    list.onclick = async (event) => {
      const button = event.target.closest("[data-chain]");
      if (!button) return;
      const top = list.scrollTop;
      state.selected = button.dataset.chain;
      state.disabled = new Set();
      state.result = null;
      state.error = "";
      await refreshResult(state.chains.find((chain) => chain.id === state.selected));
      await renderWrappers(root, appState);
      const next = root.querySelector("#wr-list");
      if (next) next.scrollTop = top;
    };
  }
  const filter = root.querySelector("#wr-filter");
  if (filter) {
    filter.oninput = () => {
      state.filter = filter.value;
      list.innerHTML = chainListHtml();
    };
  }
  root.querySelectorAll("[data-toggle]").forEach((checkbox) => {
    checkbox.onchange = async () => {
      if (checkbox.checked) state.disabled.delete(checkbox.dataset.toggle);
      else state.disabled.add(checkbox.dataset.toggle);
      await refreshResult(current);
      await renderWrappers(root, appState);
    };
  });
  const copy = root.querySelector("#wr-copy");
  const sourceSelect = root.querySelector("#wr-source");
  if (sourceSelect) {
    sourceSelect.onchange = () => {
      state.sourceId = sourceSelect.value;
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
  if (run) {
    run.onclick = async () => {
      if (!state.sourceId || current?.kind !== "select") return;
      state.busy = true;
      state.error = "";
      try {
        const result = await bridge.rpc("executeSql", {
          sourceId: state.sourceId,
          sql: state.result.sql,
          maxRows: 100,
        });
        state.result = { ...state.result, rows: result };
      } catch (error) {
        state.error = errorMessage(error);
      } finally {
        state.busy = false;
        await renderWrappers(root, appState);
      }
    };
  }
}

async function loadChains(root, appState) {
  try {
    const response = await bridge.rpc("wrapperChains", {});
    state.chains = response.chains || [];
    state.files = response.files || [];
    state.loaded = true;
    state.selected = state.chains[0]?.id || "";
    state.disabled = new Set();
    state.result = null;
    state.error = "";
    if (state.chains.length) await refreshResult(state.chains[0]);
  } catch (error) {
    state.loaded = true;
    state.error = errorMessage(error);
    appState.toast(state.error);
  }
  await renderWrappers(root, appState);
}

async function refreshResult(chain) {
  if (!chain) return;
  try {
    state.result = await bridge.rpc("renderWrapper", {
      chain,
      disabled: [...state.disabled],
    });
    state.error = "";
  } catch (error) {
    state.error = errorMessage(error);
    state.result = null;
  }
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

function rowsHtml(result) {
  const rows = result.rows.rows || [];
  if (!result.rows.columns?.length) {
    return `<div class="mb-pill">Affected: ${result.rows.affected ?? 0} · ${result.rows.elapsedMs ?? 0} ms</div>`;
  }
  return `
    <div class="mb-row">
      <span class="mb-pill">${rows.length} rows</span>
      <span class="mb-pill">${result.rows.elapsedMs ?? 0} ms</span>
    </div>
    <div class="mb-table-wrap">
      <table class="mb-table">
        <thead><tr>${result.rows.columns.map((column) => `<th>${escapeHtml(column.name)}</th>`).join("")}</tr></thead>
        <tbody>${rows.map((row) => `<tr>${row.map((cell) => `<td>${cell === null ? "<span class=mb-empty>NULL</span>" : escapeHtml(cell)}</td>`).join("")}</tr>`).join("")}</tbody>
      </table>
    </div>`;
}
