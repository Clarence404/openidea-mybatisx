import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { markHtml, searchFor } from "./search.js";
import { bodyHtml } from "./statement.js";
import { ISSUE_PAGE } from "./reader.js";
import { MAX_ROWS, errorMessage, escapeHtml, redraw } from "./util.js";

let selectedFqn = "";
// 空的是选中了 Mapper 自己。
let selectedMethod = "";
let detailMode = "method";
let onlyIssues = false;
// 展开着的 Mapper。
const opened = new Set();
// 搜索时因为方法命中的 Mapper 是展开的：`folded` 是又收起来的，`complete` 是命中的全部列出来的。换个词搜就重来。
const folded = new Set();
const complete = new Set();
const MAX_HITS = 5;
// 先画这么多个 Mapper、列这么多条问题；往下滚、点「再显示」时加一页。换个条件就重来。
let drawn = MAX_ROWS;
let issueLimit = ISSUE_PAGE;

export function renderMappers(root, appState) {
  const snapshot = appState.snapshot;
  const zh = appState.isZh;
  if (!snapshot.mappers.some((mapper) => mapper.fqn === selectedFqn)) {
    selectedFqn = snapshot.mappers[0]?.fqn || "";
    selectedMethod = "";
  }
  let index = indexOf(appState);
  const selected = index.mappers.get(selectedFqn);
  // 刷新后选中的方法可能已经改名或删掉。
  if (!selected || (!selected.pending && !rowsOf(selected, index.xmls.get(selectedFqn)).some((row) => row.name === selectedMethod))) selectedMethod = "";
  // 刷新后先读正在看的那个。
  if (selected?.pending) appState.reader?.first([selected.path]);
  redraw(
    root,
    `
    <div class="mb-row mb-toolbar">
      <input id="mapper-filter" class="mb-input" value="${escapeHtml(appState.filter)}"
        placeholder="${escapeHtml(text(zh, "搜索 Mapper、方法名、XML 语句；带点号时按包名或 Mapper.方法 找", "Search mappers, methods, XML statements. With a dot: packages or Mapper.method"))}" />
      <label class="mb-check"><input id="mapper-only-issues" type="checkbox" ${onlyIssues ? "checked" : ""}/> ${text(zh, "只看问题", "Issues only")}</label>
      <button id="mapper-fold" class="mb-btn">${text(zh, "全部收起", "Collapse all")}</button>
      <span id="mapper-count" class="mb-pill"></span>
      <span id="mapper-xmls" class="mb-pill"></span>
      <span id="mapper-issue-count" class="mb-pill"></span>
    </div>
    ${snapshot.cut ? `<div class="mb-notice">${text(zh, "项目里的文件太多，可能没有列全。没列出的在编辑器里照常跳转和检查。", "This project has too many files, so some mappers may be missing here. They still have navigation and inspections in the editor.")}</div>` : ""}
    <div id="mapper-progress" class="mb-reading"></div>
    <div class="mb-split mb-mapper-split">
      <section class="mb-pane mb-left-pane">
        <div id="mapper-list" class="mb-card mb-tree-card">
          <div id="mapper-tree" class="mb-tree"></div>
        </div>
        <div class="mb-card mb-issue-card">
          <strong>${text(zh, "静态检查", "Inspections")}</strong>
          <div id="mapper-issues"></div>
        </div>
      </section>
      <section class="mb-pane">
        <div class="mb-card mb-detail-card">
          <div id="mapper-detail-tabs" class="mb-detail-tabs"></div>
          <div id="mapper-detail"></div>
        </div>
      </section>
    </div>
  `,
  );

  const tree = root.querySelector("#mapper-tree");
  const detail = root.querySelector("#mapper-detail");
  const detailTabs = root.querySelector("#mapper-detail-tabs");
  const issues = root.querySelector("#mapper-issues");
  const filter = root.querySelector("#mapper-filter");
  const only = root.querySelector("#mapper-only-issues");

  const count = root.querySelector("#mapper-count");
  const fold = root.querySelector("#mapper-fold");

  const progress = root.querySelector("#mapper-progress");
  const list = root.querySelector("#mapper-list");

  let shown = [];
  const rows = (from, to, current) => treeHtml(index, shown.slice(from, to), current, searchFor(appState.filter), zh);
  const currentOf = () =>
    shown.find(({ mapper, rows }) => mapper.fqn === selectedFqn && (!selectedMethod || rows.some((row) => row.name === selectedMethod)))?.mapper;
  const draw = () => {
    const search = searchFor(appState.filter);
    shown = findMappers(index, search);
    // 选中的不在列表里时，右边不显示它；清空搜索后还是它。
    const current = currentOf();
    const all = index.all.length;
    count.textContent = `${shown.length < all ? `${shown.length} / ` : ""}${all} ${text(zh, "个 Mapper", "mappers")}`;
    fold.disabled = !shown.some(isOpen);
    root.querySelector("#mapper-xmls").textContent = `${snapshot.xmlMappers.length} XML`;
    root.querySelector("#mapper-issue-count").textContent = `${index.issueCount} ${text(zh, "个问题", "issues")}`;
    progress.innerHTML = progressHtml(appState, zh);
    progress.hidden = !progress.innerHTML;
    redraw(tree, treeHtml(index, shown.slice(0, drawn), current, search, zh));
    redraw(detailTabs, detailTabsHtml(zh));
    detailTabs.hidden = !current || !selectedMethod;
    detail.innerHTML = detailHtml(appState, index, current, zh);
    redraw(issues, issueList(appState, index, shown.map(({ mapper }) => mapper), zh));
  };
  // 读到新内容时只换列表和右边的内容：输入框、滚动位置都不动。
  appState.onProgress?.("mappers", () => {
    index = indexOf(appState);
    if (!index.mappers.has(selectedFqn)) selectedFqn = snapshot.mappers[0]?.fqn || "";
    draw();
  });
  // 快滚到底时接着画，前面的不动。
  list.onscroll = () => {
    if (drawn >= shown.length || list.scrollTop + list.clientHeight < list.scrollHeight - 400) return;
    tree.insertAdjacentHTML("beforeend", rows(drawn, drawn + MAX_ROWS, currentOf()));
    drawn += MAX_ROWS;
  };
  progress.onclick = (event) => {
    if (event.target.closest("[data-retry]")) appState.reader.retry();
  };

  filter.oninput = () => {
    appState.filter = filter.value;
    folded.clear();
    complete.clear();
    startOver();
    draw();
    // 最像的排在最前，从头看起。
    if (tree.parentElement) tree.parentElement.scrollTop = 0;
  };
  only.onchange = () => {
    onlyIssues = only.checked;
    startOver();
    draw();
  };
  fold.onclick = () => {
    for (const item of shown.filter(isOpen)) toggle(item);
    draw();
  };
  tree.onclick = (event) => {
    const more = event.target.closest("[data-more]");
    if (more) {
      complete.add(more.dataset.more);
      draw();
      return;
    }
    // 点一下展开，再点一下收起。点箭头时右边的内容不变。
    const mapper = event.target.closest("[data-mapper]");
    if (mapper) {
      const item = shown.find((item) => item.mapper.fqn === mapper.dataset.mapper);
      toggle(item);
      // 还没读到的先读它，读到了会自己画出来。
      if (item.mapper.pending) appState.reader?.first([item.mapper.path]);
      if (!event.target.closest(".mb-tree-caret")) {
        selectedFqn = mapper.dataset.mapper;
        selectedMethod = "";
      }
      draw();
      return;
    }
    const method = event.target.closest("[data-method]");
    if (method) {
      selectRow(method.dataset.owner, method.dataset.method, "method");
      draw();
      return;
    }
    const statement = event.target.closest("[data-xml-statement]");
    if (statement) {
      selectRow(statement.dataset.owner, statement.dataset.xmlStatement, "xml");
      draw();
    }
  };
  detailTabs.onclick = (event) => {
    const tab = event.target.closest("[data-detail]");
    if (!tab) return;
    detailMode = tab.dataset.detail;
    draw();
  };
  detail.onclick = async (event) => {
    const target = event.target.closest("[data-open]");
    if (!target) return;
    await openLocation(target, appState);
  };
  issues.onclick = async (event) => {
    if (event.target.closest("[data-more-issues]")) {
      issueLimit += ISSUE_PAGE;
      draw();
      return;
    }
    if (event.target.closest("[data-retry]")) {
      appState.reader.retry();
      return;
    }
    const target = event.target.closest("[data-open]");
    if (!target) return;
    await openLocation(target, appState);
  };
  draw();
}

function startOver() {
  drawn = MAX_ROWS;
  issueLimit = ISSUE_PAGE;
}

function progressHtml({ reader }, zh) {
  if (!reader) return "";
  if (reader.failed) {
    return `<div class="mb-notice">${text(zh, `只读到 ${reader.read} / ${reader.total} 个文件的方法，搜索结果可能不全。`, `The methods of ${reader.read} of ${reader.total} files were read. A search may miss some.`)}
      <button class="mb-btn" data-retry>${text(zh, "重试", "Retry")}</button></div>`;
  }
  if (reader.complete) return "";
  return `<div class="mb-empty">${text(zh, `正在读取方法 ${reader.read} / ${reader.total}，按方法名搜索可能不全。`, `Reading methods, ${reader.read} of ${reader.total}. A search by method may miss some.`)}</div>`;
}

const canOpen = ({ mapper, rows }) => rows.length > 0 || Boolean(mapper.pending);

function isOpen(item) {
  const { mapper, hits } = item;
  return canOpen(item) && (hits ? !folded.has(mapper.fqn) : opened.has(mapper.fqn));
}

function toggle(item) {
  if (!canOpen(item)) return;
  const { fqn } = item.mapper;
  const marks = item.hits ? folded : opened;
  if (!marks.delete(fqn)) marks.add(fqn);
  // 选中的方法随 Mapper 收起来了，改为选中这个 Mapper。
  if (fqn === selectedFqn && !isOpen(item)) selectedMethod = "";
}

function selectRow(fqn, name, mode) {
  selectedFqn = fqn;
  selectedMethod = name;
  detailMode = mode;
  // 在搜索结果里选的，清空搜索后也看得到。
  opened.add(fqn);
}

async function openLocation(target, appState) {
  try {
    await bridge.rpc("openLocation", {
      path: target.dataset.path || "",
      line: Number(target.dataset.line || 0),
      character: Number(target.dataset.character || 0),
    });
  } catch (error) {
    appState.toast(errorMessage(error));
  }
}

// 每输入一个字都要对全部 Mapper 过滤一遍，先按名称和路径建好索引。
function indexOf({ snapshot, reader }) {
  // 演示数据没有逐个给出问题数，按路径数出来。
  const counts = new Map();
  if (!reader) for (const { path } of snapshot.issues) counts.set(path, (counts.get(path) || 0) + 1);
  const xmls = new Map(snapshot.xmlMappers.map((xml) => [xml.namespace, xml]));
  const issuesOf = (mapper) => (reader ? mapper.issues : (counts.get(mapper.path) || 0) + (counts.get(xmls.get(mapper.fqn)?.path) || 0));
  return {
    all: snapshot.mappers,
    // 不同模块可能有同名的接口，按名称找时取第一个。
    mappers: new Map([...snapshot.mappers].reverse().map((mapper) => [mapper.fqn, mapper])),
    xmls,
    issues: snapshot.issues,
    issuesOf,
    issueCount: snapshot.mappers.reduce((sum, mapper) => sum + issuesOf(mapper), 0),
  };
}

// 名字以输入开头的排最前，名字里有的其次，最后是只有方法或语句里有的（`hits`，`rows` 里只有命中的）。
function findMappers(index, { full, rank }) {
  const found = [];
  for (const mapper of index.all) {
    const xml = index.xmls.get(mapper.fqn);
    if (onlyIssues && !index.issuesOf(mapper)) continue;
    const all = rowsOf(mapper, xml);
    const order = rank(full ? mapper.fqn : mapper.simpleName);
    if (order >= 0) {
      found.push({ mapper, order, rows: all });
      continue;
    }
    const rows = all.filter((row) => rank(full ? `${mapper.fqn}.${row.name}` : row.name) >= 0);
    if (rows.length) found.push({ mapper, order: 2, rows, hits: true });
  }
  return found.sort((a, b) => a.order - b.order);
}

// 一个 Mapper 下面的行：接口的方法，然后是接口里没有的 XML 语句。
function rowsOf(mapper, xml) {
  const statements = xml?.statements || [];
  const methods = new Set(mapper.methods.map((method) => method.name));
  return [
    ...mapper.methods.map(({ name }) => ({ name, kind: statements.find((item) => item.id === name)?.kind })),
    ...statements.filter((item) => !methods.has(item.id)).map(({ id, kind }) => ({ name: id, kind, xmlOnly: true })),
  ];
}

function detailTabsHtml(zh) {
  return [
    ["method", text(zh, "方法", "Method")],
    ["xml", text(zh, "XML 语句", "XML Statement")],
  ]
    .map(([id, label]) => `<button class="mb-detail-tab ${detailMode === id ? "active" : ""}" data-detail="${id}">${label}</button>`)
    .join("");
}

function treeHtml(index, shown, current, { query, full }, zh) {
  if (!shown.length) {
    const packaged = query && !full && index.all.some((mapper) => mapper.fqn.toLowerCase().includes(`.${query}`));
    const example = `<code>.${escapeHtml(query)}</code>`;
    const hint = packaged ? text(zh, `按包名找请输入 ${example}`, `Type ${example} to search the packages.`) : "";
    return `<div class="mb-empty">${text(zh, "没有匹配的 Mapper。", "No matching mappers.")} ${hint}</div>`;
  }
  return shown
    .map((item) => {
      const { mapper, rows, hits } = item;
      const { fqn, simpleName } = mapper;
      const active = mapper === current && !selectedMethod;
      // 按全名找时，命中的可以从包名一直到方法名。
      const whole = hits ? `${fqn}.${rows[0].name}` : fqn;
      const at = fqn.length - simpleName.length;
      const name = full ? markHtml(whole, query, at, fqn.length) : markHtml(simpleName, query);
      const inPackage = markHtml(whole, full ? query : "", 0, Math.max(at - 1, 0));
      const open = isOpen(item);
      const listed = !open ? [] : hits && !complete.has(fqn) ? rows.slice(0, MAX_HITS) : rows;
      const rest = open ? rows.length - listed.length : 0;
      return `<div class="mb-tree-node">
        <button class="mb-tree-row mb-tree-mapper ${active ? "active" : ""}" data-mapper="${escapeHtml(fqn)}" ${canOpen(item) ? `aria-expanded="${open}"` : ""}>
          <span class="mb-tree-caret">${canOpen(item) ? (open ? "▾" : "▸") : ""}</span>
          <span class="mb-tree-label" title="${escapeHtml(fqn)}">${name} <small>${inPackage}</small></span>
          ${mapper.framework ? `<span class="mb-pill">${escapeHtml(mapper.framework)}</span>` : ""}
        </button>
        ${listed.map((row) => rowHtml(row, fqn, mapper === current && row.name === selectedMethod, query, full)).join("")}
        ${open && mapper.pending ? `<div class="mb-tree-row mb-tree-method mb-empty">${text(zh, "正在读取...", "Loading...")}</div>` : ""}
        ${rest ? `<button class="mb-tree-row mb-tree-method mb-tree-more" data-more="${escapeHtml(fqn)}">${text(zh, `还有 ${rest} 个，全部列出`, `${rest} more, show all`)}</button>` : ""}
      </div>`;
    })
    .join("");
}

function rowHtml({ name, kind, xmlOnly }, fqn, active, query, full) {
  const label = full ? markHtml(`${fqn}.${name}`, query, fqn.length + 1) : markHtml(name, query);
  return `<button class="mb-tree-row mb-tree-method ${active ? "active" : ""}" data-owner="${escapeHtml(fqn)}" ${xmlOnly ? "data-xml-statement" : "data-method"}="${escapeHtml(name)}">
    <span class="mb-tree-dot">${xmlOnly ? "◇" : "ƒ"}</span>
    <span class="mb-tree-label">${label}</span>
    ${kind ? `<span class="mb-pill">${escapeHtml(kind)}</span>` : ""}
  </button>`;
}

// 选中 Mapper 自己时显示的概况。没有方法的 Mapper（只用 BaseMapper 自带的）也能从这里打开文件。
function mapperHtml(mapper, xml, zh) {
  const { simpleName, range } = mapper;
  const methods = mapper.methods.length;
  const statements = xml?.statements.length || 0;
  return `
    <div class="mb-detail-title">${escapeHtml(simpleName)}</div>
    <div class="mb-file-path">${escapeHtml(mapper.fqn.slice(0, -simpleName.length - 1))}</div>
    <div class="mb-row">
      ${mapper.entityType ? `<span class="mb-pill">${text(zh, "实体", "entity")} ${escapeHtml(mapper.entityType)}</span>` : ""}
      <span class="mb-pill">${text(zh, `${methods} 个方法`, `${methods} ${methods === 1 ? "method" : "methods"}`)}</span>
      <span class="mb-pill">${xml ? text(zh, `${statements} 条 XML 语句`, `${statements} XML ${statements === 1 ? "statement" : "statements"}`) : text(zh, "无 XML", "no XML")}</span>
    </div>
    <div class="mb-detail-section">
      <strong>${text(zh, "文件", "Files")}</strong>
      <div class="mb-row">
        <button class="mb-btn" data-open="java" data-path="${escapeHtml(mapper.path)}"
          data-line="${range?.start.line ?? 0}" data-character="${range?.start.character ?? 0}">Java</button>
        ${xml ? `<button class="mb-btn" data-open="xml" data-path="${escapeHtml(xml.path)}" data-line="0" data-character="0">XML</button>` : ""}
      </div>
      <div class="mb-file-path">${escapeHtml(mapper.path)}</div>
      ${xml ? `<div class="mb-file-path">${escapeHtml(xml.path)}</div>` : ""}
    </div>
  `;
}

const loadingHtml = (zh) => `<div class="mb-empty">${text(zh, "正在读取...", "Loading...")}</div>`;

function detailHtml({ reader }, index, mapper, zh) {
  if (!mapper) {
    return `<div class="mb-empty">${text(zh, "选择左侧 Mapper 查看详情。", "Select a mapper on the left.")}</div>`;
  }
  let xml = index.xmls.get(mapper.fqn);
  if (mapper.pending) return loadingHtml(zh);
  if (!selectedMethod) return mapperHtml(mapper, xml, zh);
  if (reader) {
    const full = reader.detail(mapper.path);
    if (!full) return loadingHtml(zh);
    if (full.error) return `<div class="mb-error-box">${escapeHtml(errorMessage(full.error))}</div>`;
    mapper = { ...mapper, methods: full.methods };
    xml = xml && { ...xml, statements: full.statements };
  }
  if (detailMode === "method") {
    const method = mapper.methods.find((item) => item.name === selectedMethod);
    if (!method) {
      return `<div class="mb-empty">${escapeHtml(text(zh, `接口里没有 ${selectedMethod} 方法。`, `The interface has no method ${selectedMethod}.`))}</div>`;
    }
    const statement = xml?.statements.find((item) => item.id === method.name);
    const params = method.params
      .map(
        (param) =>
          `<div class="mb-param"><code>${escapeHtml(param.name)}</code><span>${escapeHtml(param.javaType || "")}</span>${param.paramAnnotation ? `<span class="mb-pill">@Param("${escapeHtml(param.paramAnnotation)}")</span>` : ""}</div>`,
      )
      .join("");
    return `
      <div class="mb-detail-title">${escapeHtml(method.name)}</div>
      <div class="mb-row">
        <span class="mb-pill">${text(zh, "返回", "returns")} ${escapeHtml(method.returnType || "void")}</span>
        ${statement ? `<span class="mb-pill">${escapeHtml(statement.kind)}</span>` : `<span class="mb-pill">${text(zh, "无 XML", "no XML")}</span>`}
      </div>
      <div class="mb-detail-section">
        <strong>${text(zh, "参数", "Parameters")}</strong>
        ${params || `<div class="mb-empty">${text(zh, "无参数", "No parameters")}</div>`}
      </div>
      <div class="mb-detail-section">
        <strong>${text(zh, "文件", "Files")}</strong>
        <div class="mb-row">
          <button class="mb-btn" data-open="java" data-path="${escapeHtml(mapper.path)}"
            data-line="${method.range.start.line}" data-character="${method.range.start.character}">Java</button>
          ${
            statement && xml
              ? `<button class="mb-btn" data-open="xml" data-path="${escapeHtml(xml.path)}"
                  data-line="${statement.range.start.line}" data-character="${statement.range.start.character}">XML &lt;${escapeHtml(statement.kind)}&gt;</button>`
              : ""
          }
        </div>
        <div class="mb-file-path">${escapeHtml(mapper.path)}</div>
      </div>
      ${
        statement
          ? `<div class="mb-detail-section">
              <strong>XML</strong>
              <div class="mb-file-path">${escapeHtml(xml.path)}</div>
              ${bodyHtml({ path: xml.path, id: statement.id }, zh)}
            </div>`
          : ""
      }
    `;
  }
  const statement = xml?.statements.find((item) => item.id === selectedMethod);
  if (!statement) {
    return `<div class="mb-empty">${escapeHtml(text(zh, `XML 里没有 ${selectedMethod} 的语句。`, `The XML has no statement for ${selectedMethod}.`))}</div>`;
  }
  return `
    <div class="mb-detail-title">${escapeHtml(statement.id)}</div>
    <div class="mb-row">
      <span class="mb-pill">${escapeHtml(statement.kind)}</span>
      ${statement.resultType ? `<span class="mb-pill">resultType ${escapeHtml(statement.resultType)}</span>` : ""}
      ${statement.resultMap ? `<span class="mb-pill">resultMap ${escapeHtml(statement.resultMap)}</span>` : ""}
    </div>
    <div class="mb-file-path">${escapeHtml(xml.path)}</div>
    <div class="mb-row">
      <button class="mb-btn" data-open="xml" data-path="${escapeHtml(xml.path)}"
        data-line="${statement.range.start.line}" data-character="${statement.range.start.character}">${text(zh, "打开 XML", "Open XML")}</button>
    </div>
    ${bodyHtml({ path: xml.path, id: statement.id }, zh)}
  `;
}

function issueList({ reader }, index, shown, zh) {
  if (index.issueCount === 0) {
    if (reader && !reader.complete) return loadingHtml(zh);
    return `<div class="mb-success">${text(zh, "未发现 MyBatis 映射问题。", "No MyBatis inspection issues detected.")}</div>`;
  }
  // 和左边的列表用同样的过滤条件。
  const { items: issues, total, loading, error } = reader ? reader.issues(shown, issueLimit) : knownIssues(index, shown);
  if (!total) {
    return `<div class="mb-empty">${text(zh, "列出的 Mapper 没有问题。", "No issues in the mappers listed.")}</div>`;
  }
  const rest = total - issues.length;
  const more = error
    ? `<div class="mb-error-box">${escapeHtml(errorMessage(error))} <button class="mb-btn" data-retry>${text(zh, "重试", "Retry")}</button></div>`
    : loading
      ? loadingHtml(zh)
      : rest > 0
        ? `<button class="mb-btn" data-more-issues>${text(zh, `还有 ${rest} 个，再显示 ${Math.min(rest, ISSUE_PAGE)} 个`, `${rest} more, show ${Math.min(rest, ISSUE_PAGE)}`)}</button>`
        : "";
  return issues
    .map((issue) => {
      const line = issue.range?.start?.line ?? issue.line ?? 0;
      const character = issue.range?.start?.character ?? 0;
      return `
        <div class="mb-list-item" data-open="issue"
          data-path="${escapeHtml(issue.path)}" data-line="${line}" data-character="${character}">
          <div>
            <span class="mb-severity ${escapeHtml(issue.severity)}">[${escapeHtml(issue.code)}]</span>
            ${escapeHtml(issue.message)}
          </div>
          <button class="mb-btn" data-open="issue"
            data-path="${escapeHtml(issue.path)}" data-line="${line}" data-character="${character}">L${line + 1}</button>
        </div>`;
    })
    .join("") + more;
}

function knownIssues(index, shown) {
  const paths = new Set(shown.flatMap((mapper) => [mapper.path, index.xmls.get(mapper.fqn)?.path]));
  const items = index.issues.filter((issue) => paths.has(issue.path));
  return { items: items.slice(0, issueLimit), total: items.length };
}
