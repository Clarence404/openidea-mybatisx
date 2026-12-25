import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

const ISSUES_EN = {
  MB101: "The XML of the same name has another namespace",
  MB102: "No SQL: no annotation and no XML with this namespace",
  MB103: "No statement for this method in the mapper XML",
  MB104: "No mapper method for this statement",
  MB105: "${} pastes text into the SQL and allows SQL injection",
  MB106: "No WHERE: this writes the whole table",
};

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
  root.innerHTML = `
    <div class="mb-row mb-toolbar">
      <input id="mapper-filter" class="mb-input" value="${escapeHtml(appState.filter)}"
        placeholder="${escapeHtml(text(zh, "过滤 Mapper、方法名、XML 语句...", "Filter mappers, methods, XML statements..."))}" />
      <label class="mb-check"><input id="mapper-only-issues" type="checkbox" ${onlyIssues ? "checked" : ""}/> ${text(zh, "只看问题", "Issues only")}</label>
      <span class="mb-pill">${snapshot.mappers.length} Mappers</span>
      <span class="mb-pill">${snapshot.xmlMappers.length} XML</span>
      <span class="mb-pill">${snapshot.issues.length} ${text(zh, "问题", "Issues")}</span>
    </div>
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
          <div class="mb-detail-tabs">
            <button class="mb-detail-tab ${detailMode === "method" ? "active" : ""}" data-detail="method">${text(zh, "方法", "Method")}</button>
            <button class="mb-detail-tab ${detailMode === "xml" ? "active" : ""}" data-detail="xml">${text(zh, "XML 语句", "XML Statement")}</button>
          </div>
          <div id="mapper-detail"></div>
        </div>
      </section>
    </div>
  `;

  const tree = root.querySelector("#mapper-tree");
  const detail = root.querySelector("#mapper-detail");
  const issues = root.querySelector("#mapper-issues");
  const filter = root.querySelector("#mapper-filter");
  const only = root.querySelector("#mapper-only-issues");

  const draw = () => {
    tree.innerHTML = treeHtml(snapshot, appState.filter, zh);
    detail.innerHTML = detailHtml(snapshot, zh);
    issues.innerHTML = issueList(snapshot, zh);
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
      const item = snapshot.mappers.find((entry) => entry.fqn === selectedFqn);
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
  detail.onclick = async (event) => {
    const tab = event.target.closest("[data-detail]");
    if (tab) {
      detailMode = tab.dataset.detail;
      draw();
      return;
    }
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

function treeHtml(snapshot, filter, zh) {
  const query = filter.trim().toLowerCase();
  const mappers = snapshot.mappers.filter((mapper) => {
    const xml = snapshot.xmlMappers.find((item) => item.namespace === mapper.fqn);
    const hasIssue =
      snapshot.issues.some((issue) => issue.path === mapper.path) ||
      snapshot.issues.some((issue) => issue.path === xml?.path);
    if (onlyIssues && !hasIssue) return false;
    if (!query) return true;
    return (
      mapper.fqn.toLowerCase().includes(query) ||
      mapper.methods.some((method) => method.name.toLowerCase().includes(query)) ||
      (xml?.statements || []).some((statement) => statement.id.toLowerCase().includes(query))
    );
  });
  if (!mappers.length) {
    return `<div class="mb-empty">${text(zh, "没有匹配的 Mapper。", "No matching mappers.")}</div>`;
  }
  return mappers
    .map((mapper) => {
      const xml = snapshot.xmlMappers.find((item) => item.namespace === mapper.fqn);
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
          <span class="mb-tree-label">${escapeHtml(mapper.fqn)}</span>
          <span class="mb-pill">${escapeHtml(mapper.framework)}</span>
        </button>
        ${methods}
        ${unmapped}
      </div>`;
    })
    .join("");
}

function detailHtml(snapshot, zh) {
  const mapper = snapshot.mappers.find((item) => item.fqn === selectedFqn);
  if (!mapper) {
    return `<div class="mb-empty">${text(zh, "选择左侧 Mapper 查看详情。", "Select a mapper on the left.")}</div>`;
  }
  const xml = snapshot.xmlMappers.find((item) => item.namespace === mapper.fqn);
  const method = mapper.methods.find((item) => item.name === selectedMethod) || mapper.methods[0];
  if (detailMode === "method") {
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
  const statement = xml?.statements.find((item) => item.id === selectedMethod) || xml?.statements[0];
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

function issueList(snapshot, zh) {
  if (snapshot.issues.length === 0) {
    return `<div class="mb-success">${text(zh, "未发现 MyBatis 映射问题。", "No MyBatis inspection issues detected.")}</div>`;
  }
  return snapshot.issues
    .map((issue) => {
      const line = issue.range?.start?.line ?? issue.line ?? 0;
      const character = issue.range?.start?.character ?? 0;
      return `
        <div class="mb-list-item" data-open="issue"
          data-path="${escapeHtml(issue.path)}" data-line="${line}" data-character="${character}">
          <div>
            <span class="mb-severity ${escapeHtml(issue.severity)}">[${escapeHtml(issue.code)}]</span>
            ${escapeHtml(zh ? issue.message : ISSUES_EN[issue.code] || issue.message)}
          </div>
          <button class="mb-btn" data-open="issue"
            data-path="${escapeHtml(issue.path)}" data-line="${line}" data-character="${character}">L${line + 1}</button>
        </div>`;
    })
    .join("");
}
