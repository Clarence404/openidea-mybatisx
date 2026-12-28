import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml, redraw } from "./util.js";

// 上千条问题时只画前面这些，过滤后就能看到其余的。
const MAX_ISSUES = 200;

let selectedFqn = "";
let selectedMethod = "";
let detailMode = "method";
let onlyIssues = false;

export function renderMappers(root, appState) {
  const snapshot = appState.snapshot;
  const zh = appState.isZh;
  if (!snapshot.mappers.some((mapper) => mapper.fqn === selectedFqn)) {
    selectedFqn = snapshot.mappers[0]?.fqn || "";
    selectedMethod = snapshot.mappers[0]?.methods[0]?.name || "";
  }
  const index = indexOf(snapshot);
  const selected = index.mappers.get(selectedFqn);
  const names = [...(selected?.methods || []).map((item) => item.name), ...(index.xmls.get(selectedFqn)?.statements || []).map((item) => item.id)];
  // 刷新后选中的方法可能已经改名或删掉。
  if (!names.includes(selectedMethod)) selectedMethod = selected?.methods[0]?.name || "";
  redraw(
    root,
    `
    <div class="mb-row mb-toolbar">
      <input id="mapper-filter" class="mb-input" value="${escapeHtml(appState.filter)}"
        placeholder="${escapeHtml(text(zh, "过滤 Mapper、方法名、XML 语句...", "Filter mappers, methods, XML statements..."))}" />
      <label class="mb-check"><input id="mapper-only-issues" type="checkbox" ${onlyIssues ? "checked" : ""}/> ${text(zh, "只看问题", "Issues only")}</label>
      <span class="mb-pill">${snapshot.mappers.length} ${text(zh, "个 Mapper", "mappers")}</span>
      <span class="mb-pill">${snapshot.xmlMappers.length} XML</span>
      <span class="mb-pill">${snapshot.issues.length} ${text(zh, "个问题", "issues")}</span>
    </div>
    ${snapshot.cut ? `<div class="mb-notice">${text(zh, `项目太大，这里只列出 ${snapshot.mappers.length} 个 Mapper。没列出的在编辑器里照常跳转和检查。`, `This project is too big to list everything: ${snapshot.mappers.length} mappers are shown. The others still have navigation and inspections in the editor.`)}</div>` : ""}
    <div class="mb-split mb-mapper-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card mb-tree-card">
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

  const draw = () => {
    const shown = shownMappers(index, appState.filter);
    redraw(tree, treeHtml(index, shown, zh));
    redraw(detailTabs, detailTabsHtml(zh));
    detail.innerHTML = detailHtml(index, zh);
    issues.innerHTML = issueList(index, shown, zh);
  };

  filter.oninput = () => {
    appState.filter = filter.value;
    draw();
  };
  only.onchange = () => {
    onlyIssues = only.checked;
    draw();
  };
  tree.onclick = (event) => {
    const mapper = event.target.closest("[data-mapper]");
    if (mapper) {
      selectedFqn = mapper.dataset.mapper;
      const item = index.mappers.get(selectedFqn);
      selectedMethod = item?.methods[0]?.name || "";
      draw();
      return;
    }
    const method = event.target.closest("[data-method]");
    if (method) {
      selectedMethod = method.dataset.method;
      detailMode = "method";
      draw();
      return;
    }
    const statement = event.target.closest("[data-xml-statement]");
    if (statement) {
      selectedMethod = statement.dataset.xmlStatement;
      detailMode = "xml";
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
    const target = event.target.closest("[data-open]");
    if (!target) return;
    await openLocation(target, appState);
  };
  draw();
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
function indexOf(snapshot) {
  return {
    all: snapshot.mappers,
    // 不同模块可能有同名的接口，按名称找时取第一个。
    mappers: new Map([...snapshot.mappers].reverse().map((mapper) => [mapper.fqn, mapper])),
    xmls: new Map(snapshot.xmlMappers.map((xml) => [xml.namespace, xml])),
    issues: snapshot.issues,
    issuePaths: new Set(snapshot.issues.map((issue) => issue.path)),
  };
}

function shownMappers(index, filter) {
  const query = filter.trim().toLowerCase();
  return index.all.filter((mapper) => {
    const xml = index.xmls.get(mapper.fqn);
    if (onlyIssues && !index.issuePaths.has(mapper.path) && !index.issuePaths.has(xml?.path)) return false;
    if (!query) return true;
    return (
      mapper.fqn.toLowerCase().includes(query) ||
      mapper.methods.some((method) => method.name.toLowerCase().includes(query)) ||
      (xml?.statements || []).some((statement) => statement.id.toLowerCase().includes(query))
    );
  });
}

function detailTabsHtml(zh) {
  return [
    ["method", text(zh, "方法", "Method")],
    ["xml", text(zh, "XML 语句", "XML Statement")],
  ]
    .map(([id, label]) => `<button class="mb-detail-tab ${detailMode === id ? "active" : ""}" data-detail="${id}">${label}</button>`)
    .join("");
}

function treeHtml(index, mappers, zh) {
  if (!mappers.length) {
    return `<div class="mb-empty">${text(zh, "没有匹配的 Mapper。", "No matching mappers.")}</div>`;
  }
  return mappers
    .map((mapper) => {
      const xml = index.xmls.get(mapper.fqn);
      const selected = mapper.fqn === selectedFqn;
      const methods = selected
        ? mapper.methods
            .map((method) => {
              const statement = xml?.statements.find((item) => item.id === method.name);
              return `<button class="mb-tree-row mb-tree-method ${method.name === selectedMethod ? "active" : ""}" data-method="${escapeHtml(method.name)}">
                <span class="mb-tree-dot">ƒ</span>
                <span class="mb-tree-label">${escapeHtml(method.name)}</span>
                ${statement ? `<span class="mb-pill">${escapeHtml(statement.kind)}</span>` : ""}
              </button>`;
            })
            .join("")
        : "";
      const unmapped = selected
        ? (xml?.statements || [])
            .filter((statement) => !mapper.methods.some((method) => method.name === statement.id))
            .map(
              (statement) => `<button class="mb-tree-row mb-tree-method ${detailMode === "xml" && selectedMethod === statement.id ? "active" : ""}" data-xml-statement="${escapeHtml(statement.id)}">
                <span class="mb-tree-dot">◇</span>
                <span class="mb-tree-label">${escapeHtml(statement.id)}</span>
                <span class="mb-pill">${escapeHtml(statement.kind)}</span>
              </button>`,
            )
            .join("")
        : "";
      return `<div class="mb-tree-node">
        <button class="mb-tree-row mb-tree-mapper ${selected ? "active" : ""}" data-mapper="${escapeHtml(mapper.fqn)}">
          <span class="mb-tree-caret">${selected ? "▾" : "▸"}</span>
          <span class="mb-tree-label" title="${escapeHtml(mapper.fqn)}">${escapeHtml(mapper.simpleName)} <small>${escapeHtml(mapper.fqn.slice(0, -mapper.simpleName.length - 1))}</small></span>
          <span class="mb-pill">${escapeHtml(mapper.framework)}</span>
        </button>
        ${methods}
        ${unmapped}
      </div>`;
    })
    .join("");
}

function detailHtml(index, zh) {
  const mapper = index.mappers.get(selectedFqn);
  if (!mapper) {
    return `<div class="mb-empty">${text(zh, "选择左侧 Mapper 查看详情。", "Select a mapper on the left.")}</div>`;
  }
  const xml = index.xmls.get(mapper.fqn);
  if (detailMode === "method") {
    const method = mapper.methods.find((item) => item.name === selectedMethod);
    if (!method && selectedMethod) {
      return `<div class="mb-empty">${escapeHtml(text(zh, `接口里没有 ${selectedMethod} 方法。`, `The interface has no method ${selectedMethod}.`))}</div>`;
    }
    if (!method) {
      return `<div class="mb-empty">${text(zh, "这个 Mapper 没有方法。", "This mapper has no methods.")}</div>`;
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
              <pre class="mb-code">${escapeHtml(statement.rawBody || "")}</pre>
            </div>`
          : ""
      }
    `;
  }
  // 选了方法就只看它的语句：拿 XML 里的第一条顶替，会当成是它的。
  const statement = selectedMethod ? xml?.statements.find((item) => item.id === selectedMethod) : xml?.statements[0];
  if (!statement && selectedMethod) {
    return `<div class="mb-empty">${escapeHtml(text(zh, `XML 里没有 ${selectedMethod} 的语句。`, `The XML has no statement for ${selectedMethod}.`))}</div>`;
  }
  if (!statement) {
    return `<div class="mb-empty">${text(zh, "这个 Mapper 没有 XML 语句。", "This mapper has no XML statements.")}</div>`;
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
    <pre class="mb-code">${escapeHtml(statement.rawBody || "")}</pre>
  `;
}

function issueList(index, shown, zh) {
  if (index.issues.length === 0) {
    return `<div class="mb-success">${text(zh, "未发现 MyBatis 映射问题。", "No MyBatis inspection issues detected.")}</div>`;
  }
  // 和左边的列表用同样的过滤条件。
  const paths = new Set(shown.flatMap((mapper) => [mapper.path, index.xmls.get(mapper.fqn)?.path]));
  const issues = index.issues.filter((issue) => paths.has(issue.path));
  if (!issues.length) {
    return `<div class="mb-empty">${text(zh, "列出的 Mapper 没有问题。", "No issues in the mappers listed.")}</div>`;
  }
  const rest = issues.length - MAX_ISSUES;
  const more =
    rest > 0
      ? `<div class="mb-empty">${text(zh, `还有 ${rest} 个，过滤 Mapper 后查看。`, `${rest} more. Filter the mappers to see them.`)}</div>`
      : "";
  return issues
    .slice(0, MAX_ISSUES)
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
