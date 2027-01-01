import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { markHtml, searchFor } from "./search.js";
import { bodyHtml, keepBody } from "./statement.js";
import {
  MAX_ROWS,
  currentSourceId,
  errorMessage,
  escapeHtml,
  hasSource,
  moreRowsHtml,
  onReadingClick,
  readingHtml,
  redraw,
  resultHtml,
  sourceOptionsHtml,
  whileSame,
} from "./util.js";

const state = {
  selected: "",
  // 从编辑器打开的语句。快照里不一定有：刚写的、没有对应接口的、项目太大没列出的。
  opened: null,
  // 刚从编辑器打开，要滚动到它的 SQL。
  reveal: false,
  params: "{}",
  paramsFor: "",
  // 正在读示例参数的 Promise。
  paramsRead: null,
  sql: "",
  // 这份 SQL 是没填参数的预览。
  sketch: false,
  error: "",
  sourceId: "",
  result: null,
  // 正在渲染或执行的语句：换到别的语句时，那一个照样能用。
  busy: new Set(),
  filter: "",
};

export function openStatement({ path, id, namespace, kind, body, sql, error }) {
  const key = `${path}#${id}`;
  keepBody({ path, id }, body);
  Object.assign(state, {
    opened: { key, path, id, namespace, kind },
    selected: key,
    reveal: true,
    filter: "",
    sql: sql || "",
    sketch: Boolean(sql),
    error: error ? errorMessage(error) : "",
    result: null,
  });
}

export function renderDynamicSql(root, appState) {
  const zh = appState.isZh;
  const { reader } = appState;
  let allStatements = collectStatements(appState.snapshot);
  const missing = !allStatements.some((item) => item.key === state.selected);
  // 刷新后，正在看的语句可能只是还没读到：先读它，等读到了再画。
  const owner = missing && reader?.entries.find((entry) => entry.pending && entry.xml && state.selected.startsWith(`${entry.xml}#`));
  if (owner) reader.first([owner.path]);
  if (missing && !owner) {
    state.selected = allStatements[0]?.key || "";
    state.sql = "";
    state.sketch = false;
    state.result = null;
  }
  const current = selectedStatement(allStatements);
  if (current && state.paramsFor !== state.selected) {
    state.paramsFor = state.selected;
    state.params = "{}";
    state.paramsRead = loadParams(root, appState, current);
  }
  const statements = filterStatements(allStatements, state.filter);
  const sources = appState.snapshot.connectedSources || [];
  state.sourceId = currentSourceId(sources, state.sourceId);
  const busy = state.busy.has(state.selected);
  const cannotRun =
    current?.kind !== "select"
      ? text(zh, "只能执行 SELECT", "SELECT only")
      : hasSource(state.sourceId)
        ? ""
        : text(zh, "请选择数据源", "Choose a data source");
  redraw(
    root,
    `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${text(zh, "XML 语句", "XML Statements")}</strong>
            <span id="ds-count" class="mb-pill">${countText(statements, allStatements, reader, zh)}</span>
          </div>
          <input id="ds-filter" class="mb-input" value="${escapeHtml(state.filter)}"
            placeholder="${escapeHtml(text(zh, "搜索语句 id、Mapper、类型；带点号时按全名找", "Search statement ids, mappers, kinds. With a dot: full names"))}" />
          <div id="ds-progress" class="mb-reading"></div>
          ${
            allStatements.length
              ? `<div id="ds-statement-list" class="mb-statement-list">${statementListHtml(statements, zh)}</div>`
              : `<div class="mb-empty">${
                  reader?.reading
                    ? text(zh, "正在读取 Mapper XML...", "Reading the mapper XML...")
                    : reader && !reader.complete
                      ? text(zh, "读过的文件里没有 Mapper XML 语句。", "No Mapper XML statements in the files read so far.")
                      : text(zh, "项目里还没有 Mapper XML 语句。", "No Mapper XML statements found.")
                }</div>`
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
                 ${bodyHtml(current, zh, "mb-raw-body")}`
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
            <button id="ds-run" class="mb-btn" ${cannotRun || busy ? "disabled" : ""} title="${escapeHtml(cannotRun)}">${busy ? text(zh, "处理中...", "Working...") : text(zh, "执行", "Run")}</button>
          </div>
          <textarea id="ds-params" class="mb-textarea" spellcheck="false">
${escapeHtml(state.params)}</textarea>
          <div class="mb-empty">${text(
            zh,
            "支持 if / choose / where / set / trim / foreach / include / bind；无法安全解释的 OGNL 会直接报错。",
            "Supports if / choose / where / set / trim / foreach / include / bind. Unsupported OGNL is rejected instead of guessed.",
          )}</div>
          ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
          ${
            state.sketch
              ? `<div class="mb-notice">${text(
                  zh,
                  "这是所有条件都成立时的 SQL，还没有代入参数。填好参数后点渲染或执行。",
                  "This is the SQL with every condition met and no parameters filled in. Fill them in, then render or run.",
                )}</div>`
              : ""
          }
          ${state.sql ? `<pre class="mb-code mb-sql-result">${escapeHtml(state.sql)}</pre>` : ""}
          ${state.result ? resultHtml(state.result, zh) : ""}
        </div>
      </section>
    </div>
  `,
  );
  const list = root.querySelector("#ds-statement-list");
  const filter = root.querySelector("#ds-filter");
  const progress = root.querySelector("#ds-progress");
  // 正在读时数量旁边已经写着，停下来了才在这里说。
  const drawProgress = () => {
    progress.innerHTML = reader?.reading ? "" : readingHtml(reader, zh);
    progress.hidden = !progress.innerHTML;
  };
  drawProgress();
  progress.onclick = (event) => onReadingClick(event, reader);
  const drawList = () => {
    drawProgress();
    const filtered = filterStatements(allStatements, state.filter);
    root.querySelector("#ds-count").textContent = countText(filtered, allStatements, reader, zh);
    if (list) redraw(list, statementListHtml(filtered, zh));
  };
  filter.oninput = () => {
    state.filter = filter.value;
    drawList();
  };
  // 读到更多语句时只换左边的列表，右边可能正在填参数。
  appState.onProgress?.("dynamicsql", () => {
    allStatements = collectStatements(appState.snapshot);
    if (!current && (allStatements.length || !reader?.reading)) renderDynamicSql(root, appState);
    else drawList();
  });
  if (list) {
    list.onclick = (event) => {
      const button = event.target.closest("[data-statement]");
      if (!button) return;
      state.selected = button.dataset.statement;
      state.sql = "";
      state.sketch = false;
      state.result = null;
      state.error = "";
      renderDynamicSql(root, appState);
    };
  }
  bind(root, appState, current);
  if (state.reveal) {
    state.reveal = false;
    for (const place of ["[data-statement].active", ".mb-sql-result", ".mb-error-box"]) {
      root.querySelector(place)?.scrollIntoView({ block: "nearest" });
    }
  }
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
      });
    }
  }
  const { opened } = state;
  if (opened && !out.some((item) => item.key === opened.key)) out.push(opened);
  return out;
}

function countText(shown, all, reader, zh) {
  return `${shown.length} / ${all.length}${reader?.reading ? ` ${text(zh, "正在读取...", "reading...")}` : ""}`;
}

function selectedStatement(statements) {
  return statements.find((item) => item.key === state.selected);
}

// id 命中的排在前面，然后是 Mapper 的名字、语句的类型。
function filterStatements(statements, filter) {
  const { query, full, rank } = searchFor(filter);
  if (!query) return statements;
  const order = (item) => {
    if (full) return rank(fullName(item));
    const id = rank(item.id);
    if (id >= 0) return id;
    if (rank(mapperName(item)) >= 0) return 2;
    return rank(item.kind) >= 0 ? 3 : -1;
  };
  return statements
    .map((item) => [order(item), item])
    .filter(([at]) => at >= 0)
    .sort((a, b) => a[0] - b[0])
    .map(([, item]) => item);
}

const fullName = (item) => `${item.namespace || ""}.${item.id}`;
const mapperName = (item) => (item.namespace || "").split(".").pop();

function statementListHtml(statements, zh) {
  if (!statements.length) {
    return `<div class="mb-empty">${text(zh, "没有匹配的语句。", "No matching statements.")}</div>`;
  }
  // 选中的排在很后面时放到最前，总能看到。
  const at = statements.findIndex((item) => item.key === state.selected);
  const rows = at < MAX_ROWS ? statements : [statements[at], ...statements];
  return (
    rows
      .slice(0, MAX_ROWS)
      .map(
        (item) => `<button class="mb-tree-row ${item.key === state.selected ? "active" : ""}" data-statement="${escapeHtml(item.key)}">
        <span class="mb-kind">${escapeHtml(item.kind)}</span>
        ${statementLabel(item)}
      </button>`,
      )
      .join("") + moreRowsHtml(statements.length, zh)
  );
}

// 语句 id 和它的 Mapper：`selectById` 这样的名字在很多 Mapper 里都有。
function statementLabel(item) {
  const { query, full } = searchFor(state.filter);
  const whole = fullName(item);
  const mapper = mapperName(item);
  const end = whole.length - item.id.length - 1;
  const id = full ? markHtml(whole, query, end + 1) : markHtml(item.id, query);
  const owner = full ? markHtml(whole, query, end - mapper.length, end) : markHtml(mapper, query);
  return `<span class="mb-tree-label" title="${escapeHtml(whole)}">${id} <small>${owner}</small></span>`;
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

function bind(root, appState, current) {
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
    render.onclick = () => evaluate(root, appState, current, false);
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
    run.onclick = () => evaluate(root, appState, current, true);
  }
}

function readParams(zh) {
  try {
    const params = JSON.parse(state.params || "{}");
    if (params && typeof params === "object" && !Array.isArray(params)) return params;
  } catch {
    // 和不是对象时一样提示。
  }
  throw new Error(text(zh, "参数必须是 JSON 对象", "Parameters must be a JSON object"));
}

// 执行前总是按现在的参数重新渲染：页面上的 SQL 可能是改参数之前的。
async function evaluate(root, appState, current, run) {
  if (!current || state.busy.has(current.key)) return;
  // 回复到了，用户可能已经在看别的语句：不能把这条的 SQL、结果或报错放到那条下面。
  let same = whileSame(() => state.selected);
  state.busy.add(current.key);
  Object.assign(state, { sql: "", sketch: false, error: "", result: null });
  renderDynamicSql(root, appState);
  try {
    // 刚选中的语句，示例参数可能还没读到。
    await state.paramsRead;
    if (!same()) return;
    const { path, id } = current;
    const { sql } = await bridge.rpc("renderDynamicSql", { path, id, params: readParams(appState.isZh) });
    if (!same()) return;
    state.sql = sql || "";
    if (!run) return;
    renderDynamicSql(root, appState);
    same = whileSame(() => [state.selected, state.sourceId, state.sql]);
    const result = await bridge.rpc("executeSql", { sourceId: state.sourceId, sql: state.sql, maxRows: 100 });
    if (same()) state.result = result;
  } catch (error) {
    if (same()) state.error = errorMessage(error);
  } finally {
    state.busy.delete(current.key);
    renderDynamicSql(root, appState);
  }
}
