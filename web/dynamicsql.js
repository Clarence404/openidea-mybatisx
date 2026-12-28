import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { currentSourceId, errorMessage, escapeHtml, hasSource, redraw, resultHtml, sourceOptionsHtml, whileSame } from "./util.js";

const state = {
  selected: "",
  params: "{}",
  paramsFor: "",
  sql: "",
  error: "",
  sourceId: "",
  result: null,
  // 正在渲染或执行的语句：换到别的语句时，那一个照样能用。
  busy: new Set(),
  filter: "",
};

export function renderDynamicSql(root, appState) {
  const zh = appState.isZh;
  const allStatements = collectStatements(appState.snapshot);
  if (!allStatements.some((item) => item.key === state.selected)) {
    state.selected = allStatements[0]?.key || "";
    state.sql = "";
    state.result = null;
  }
  const current = selectedStatement(allStatements);
  if (current && state.paramsFor !== state.selected) {
    state.paramsFor = state.selected;
    state.params = "{}";
    void loadParams(root, appState, current);
  }
  const statements = filterStatements(allStatements, state.filter);
  const sources = appState.snapshot.connectedSources || [];
  state.sourceId = currentSourceId(sources, state.sourceId);
  const busy = state.busy.has(state.selected);
  redraw(
    root,
    `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${text(zh, "XML 语句", "XML Statements")}</strong>
            <span id="ds-count" class="mb-pill">${statements.length} / ${allStatements.length}</span>
          </div>
          <input id="ds-filter" class="mb-input" value="${escapeHtml(state.filter)}"
            placeholder="${escapeHtml(text(zh, "过滤语句 id、namespace、类型...", "Filter statement id, namespace, kind..."))}" />
          ${
            allStatements.length
              ? `<div id="ds-statement-list" class="mb-statement-list">${statementListHtml(statements, zh)}</div>`
              : `<div class="mb-empty">${text(zh, "项目里还没有 Mapper XML 语句。", "No Mapper XML statements found.")}</div>`
          }
        </div>
      </section>
      <section class="mb-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${current ? escapeHtml(current.id) : text(zh, "选择语句", "Select a statement")}</strong>
            ${current ? `<span class="mb-pill">${escapeHtml(current.namespace || "")}</span>` : ""}
          </div>
          ${
            current
              ? `<div class="mb-empty">${escapeHtml(current.path)}</div>
                 <pre class="mb-code mb-raw-body">${escapeHtml(current.rawBody || "")}</pre>`
              : ""
          }
        </div>
        <div class="mb-card">
          <strong>${text(zh, "参数与求值", "Parameters & Evaluation")}</strong>
          <div class="mb-row">
            <select id="ds-source" class="mb-select">
              ${sourceOptionsHtml(sources, state.sourceId, zh, (source) => `${source.name} (${source.driver})`)}
            </select>
            <button id="ds-render" class="mb-btn primary" ${!current || busy ? "disabled" : ""}>${text(zh, "渲染 SQL", "Render SQL")}</button>
            <button id="ds-copy" class="mb-btn" ${!state.sql ? "disabled" : ""}>${text(zh, "复制", "Copy")}</button>
            <button id="ds-output" class="mb-btn" ${!state.sql ? "disabled" : ""}>${text(zh, "输出到 Output", "Send to Output")}</button>
            <button id="ds-run" class="mb-btn" ${!state.sql || !hasSource(state.sourceId) || busy || current?.kind !== "select" ? "disabled" : ""} title="${escapeHtml(text(zh, "只能执行 SELECT", "SELECT only"))}">${busy ? text(zh, "处理中...", "Working...") : text(zh, "执行", "Run")}</button>
          </div>
          <textarea id="ds-params" class="mb-textarea" spellcheck="false">
${escapeHtml(state.params)}</textarea>
          <div class="mb-empty">${text(
            zh,
            "支持 if / choose / where / set / trim / foreach / include / bind；无法安全解释的 OGNL 会直接报错。",
            "Supports if / choose / where / set / trim / foreach / include / bind. Unsupported OGNL is rejected instead of guessed.",
          )}</div>
          ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
          ${state.sql ? `<pre class="mb-code mb-sql-result">${escapeHtml(state.sql)}</pre>` : ""}
          ${state.result ? resultHtml(state.result, zh) : ""}
        </div>
      </section>
    </div>
  `,
  );
  const list = root.querySelector("#ds-statement-list");
  const filter = root.querySelector("#ds-filter");
  filter.oninput = () => {
    state.filter = filter.value;
    const filtered = filterStatements(allStatements, state.filter);
    root.querySelector("#ds-count").textContent = `${filtered.length} / ${allStatements.length}`;
    if (list) list.innerHTML = statementListHtml(filtered, zh);
  };
  if (list) {
    list.onclick = (event) => {
      const button = event.target.closest("[data-statement]");
      if (!button) return;
      state.selected = button.dataset.statement;
      state.sql = "";
      state.result = null;
      state.error = "";
      renderDynamicSql(root, appState);
    };
  }
  bind(root, appState, allStatements);
}

function collectStatements(snapshot) {
  const out = [];
  for (const mapper of snapshot.xmlMappers || []) {
    for (const statement of mapper.statements || []) {
      out.push({
        key: `${mapper.path}#${statement.id}`,
        path: mapper.path,
        namespace: mapper.namespace,
        id: statement.id,
        kind: statement.kind,
        rawBody: statement.rawBody,
        resultType: statement.resultType,
        resultMap: statement.resultMap,
      });
    }
  }
  return out;
}

function selectedStatement(statements) {
  return statements.find((item) => item.key === state.selected);
}

function filterStatements(statements, filter) {
  const query = filter.trim().toLowerCase();
  if (!query) return statements;
  return statements.filter(
    (item) =>
      item.id.toLowerCase().includes(query) ||
      (item.namespace || "").toLowerCase().includes(query) ||
      item.kind.toLowerCase().includes(query),
  );
}

function statementListHtml(statements, zh) {
  if (!statements.length) {
    return `<div class="mb-empty">${text(zh, "没有匹配的语句。", "No matching statements.")}</div>`;
  }
  return statements
    .map(
      (item) => `<button class="mb-tree-row ${item.key === state.selected ? "active" : ""}" data-statement="${escapeHtml(item.key)}">
        <span class="mb-kind">${escapeHtml(item.kind)}</span>
        <span class="mb-tree-label">${escapeHtml(item.id)}</span>
      </button>`,
    )
    .join("");
}

// 语句用到的参数由后端按 Mapper 方法的类型给出，对象参数带上用到的字段。
async function loadParams(root, appState, statement) {
  try {
    const response = await bridge.rpc("dynamicParams", { path: statement.path, id: statement.id });
    // 等待期间换了语句，或用户已经开始填，就不再覆盖。
    if (state.selected !== statement.key || state.params !== "{}") return;
    state.params = JSON.stringify(response.params || {}, null, 2);
    const editor = root.querySelector("#ds-params");
    if (editor) editor.value = state.params;
  } catch (error) {
    appState.toast(errorMessage(error));
  }
}

function bind(root, appState, statements) {
  const params = root.querySelector("#ds-params");
  if (params) {
    params.oninput = () => {
      state.params = params.value;
    };
  }
  const source = root.querySelector("#ds-source");
  if (source) {
    source.onchange = () => {
      state.sourceId = source.value;
      // 查询结果是上一个数据源的。
      state.result = null;
      renderDynamicSql(root, appState);
    };
  }
  const render = root.querySelector("#ds-render");
  if (render) {
    render.onclick = () => evaluate(root, appState, statements);
  }
  const copy = root.querySelector("#ds-copy");
  if (copy) {
    copy.onclick = async () => {
      try {
        await bridge.rpc("copyText", { text: state.sql });
        appState.toast(text(appState.isZh, "已复制 SQL", "SQL copied"));
      } catch (error) {
        appState.toast(errorMessage(error));
      }
    };
  }
  const output = root.querySelector("#ds-output");
  if (output) {
    output.onclick = async () => {
      try {
        await bridge.rpc("sendToOutput", {
          channel: "MyBatisX Dynamic SQL",
          text: `${state.sql};`,
          clear: false,
        });
        appState.toast(text(appState.isZh, "已输出到 Output", "Sent to Output"));
      } catch (error) {
        appState.toast(errorMessage(error));
      }
    };
  }
  const run = root.querySelector("#ds-run");
  if (run) {
    run.onclick = () => execute(root, appState);
  }
}

// 回复到了，用户可能已经在看别的语句：不能把这条的 SQL、结果或报错放到那条下面。
async function answer(root, appState, read, ask, done) {
  const { selected } = state;
  const same = whileSame(read);
  state.busy.add(selected);
  state.error = "";
  state.result = null;
  renderDynamicSql(root, appState);
  try {
    const response = await ask();
    if (same()) done(response);
  } catch (error) {
    if (same()) state.error = errorMessage(error);
  } finally {
    state.busy.delete(selected);
    renderDynamicSql(root, appState);
  }
}

function execute(root, appState) {
  if (!hasSource(state.sourceId) || state.busy.has(state.selected)) return;
  return answer(
    root,
    appState,
    () => [state.selected, state.sourceId, state.sql],
    () => bridge.rpc("executeSql", { sourceId: state.sourceId, sql: state.sql, maxRows: 100 }),
    (result) => {
      state.result = result;
    },
  );
}

async function evaluate(root, appState, statements) {
  const current = selectedStatement(statements);
  if (!current || state.busy.has(state.selected)) return;
  let params;
  try {
    params = JSON.parse(state.params || "{}");
    if (!params || Array.isArray(params) || typeof params !== "object") throw new Error("params");
  } catch {
    state.error = text(appState.isZh, "参数必须是 JSON 对象", "Parameters must be a JSON object");
    renderDynamicSql(root, appState);
    return;
  }
  state.sql = "";
  return answer(
    root,
    appState,
    () => [state.selected, state.params],
    () => bridge.rpc("renderDynamicSql", { path: current.path, id: current.id, params }),
    (response) => {
      state.sql = response.sql || "";
    },
  );
}
