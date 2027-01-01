import { currentZh, text } from "./i18n.js";

// 见过的数据源 id 对应的名称：连接或断开后 id 会变，名称不变。
const sourceNames = new Map();

// 界面上显示哪个数据源，就执行到哪个：id 失效时按名称找回同一个，找不到或有重名就要求重新选，不悄悄换成别的。
export function currentSourceId(sources, sourceId) {
  for (const source of sources) sourceNames.set(source.sourceId, source.name);
  if (!sourceId) return sources[0]?.sourceId || "";
  if (sources.some((source) => source.sourceId === sourceId)) return sourceId;
  const same = sources.filter((source) => source.name === sourceNames.get(sourceId));
  return same.length === 1 ? same[0].sourceId : CHOOSE_AGAIN;
}

// 和“还没选过”（空）区分开，否则下一次绘制又会自动选中第一个。
export const CHOOSE_AGAIN = "?";

export function hasSource(sourceId) {
  return Boolean(sourceId) && sourceId !== CHOOSE_AGAIN;
}

export function sourceOptionsHtml(sources, sourceId, zh, label) {
  const choose =
    sourceId === CHOOSE_AGAIN
      ? `<option value="${CHOOSE_AGAIN}" selected>${text(zh, "请选择数据源", "Choose a data source")}</option>`
      : "";
  return (
    choose +
    sources
      .map(
        (source) =>
          `<option value="${escapeHtml(source.sourceId)}" ${source.sourceId === sourceId ? "selected" : ""}>${escapeHtml(label(source))}</option>`,
      )
      .join("")
  );
}

export function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

// 渲染后的 SQL 里，动态标签原来的位置是空行，其余各行还带着 XML 的缩进：显示前收拾一下。复制和执行用的是原文。
export function tidySql(sql) {
  const [first = "", ...rest] = String(sql ?? "").split("\n").map((line) => line.trimEnd()).filter(Boolean);
  const cut = rest.reduce((least, line) => Math.min(least, line.search(/\S/)), Infinity);
  return [first.trimStart(), ...rest.map((line) => line.slice(cut))].join("\n");
}

// 每点一下、每输一个字都要重画列表，几千行会卡：只画前面这些，继续输入就能缩小范围。
export const MAX_ROWS = 200;

export function moreRowsHtml(total, zh) {
  const rest = total - MAX_ROWS;
  if (rest <= 0) return "";
  return `<div class="mb-empty">${text(zh, `还有 ${rest} 个，继续输入缩小范围。`, `${rest} more. Keep typing to narrow down.`)}</div>`;
}

// 还有文件没读时说明一下，按钮交给 `onReadingClick`。
export function readingHtml(reader, zh) {
  if (!reader || reader.complete) return "";
  const { read, total } = reader;
  if (reader.failed) {
    return `<div class="mb-notice">${text(zh, `只读到 ${read} / ${total} 个文件的方法，搜索结果可能不全。`, `The methods of ${read} of ${total} files were read. A search may miss some.`)}
      <button class="mb-btn" data-retry>${text(zh, "重试", "Retry")}</button></div>`;
  }
  if (reader.paused) {
    return `<div class="mb-notice">${text(zh, `项目很大，先读了 ${read} / ${total} 个文件。没读到的，方法和语句暂时搜不到，也没有检查。`, `This is a large project, so only ${read} of ${total} files were read. Methods and statements in the rest cannot be searched yet, and have no inspections.`)}
      <button class="mb-btn" data-read-more>${text(zh, "继续读", "Read more")}</button></div>`;
  }
  return `<div class="mb-empty">${text(zh, `正在读取方法 ${read} / ${total}，按方法名搜索可能不全。`, `Reading methods, ${read} of ${total}. A search by method may miss some.`)}</div>`;
}

export function onReadingClick(event, reader) {
  if (event.target.closest("[data-retry]")) reader.retry();
  else if (event.target.closest("[data-read-more]")) reader.readMore();
}

// 等回复时用户可能已经换了表、语句或设置：记下发请求时的条件，回复到了再比，变了就不能用它。
export function whileSame(read) {
  const before = JSON.stringify(read());
  return () => JSON.stringify(read()) === before;
}

function selectorOf(element) {
  if (element.id) return `#${CSS.escape(element.id)}`;
  const data = [...element.attributes].filter((item) => item.name.startsWith("data-"));
  if (!data.length) return "";
  return element.localName + data.map((item) => `[${item.name}="${CSS.escape(item.value)}"]`).join("");
}

// 重画会换掉所有元素：正在用的输入框要保住焦点和光标，列表要停在原来的位置。
export function redraw(root, html) {
  const active = root.contains(document.activeElement) ? document.activeElement : null;
  const selector = active ? selectorOf(active) : "";
  const range = typeof active?.selectionStart === "number" ? [active.selectionStart, active.selectionEnd] : null;
  const scrolled = [...root.querySelectorAll("[id]")].filter((item) => item.scrollTop).map((item) => [item.id, item.scrollTop]);
  // 元素被换掉时浏览器也可能发 blur，那不是用户离开。
  if (active) active.onblur = null;
  root.innerHTML = html;
  for (const [id, top] of scrolled) {
    const item = root.querySelector(`#${CSS.escape(id)}`);
    if (item) item.scrollTop = top;
  }
  const next = selector ? root.querySelector(selector) : null;
  if (!next) return;
  next.focus({ preventScroll: true });
  if (range && typeof next.selectionStart === "number") next.setSelectionRange(...range);
}

export function resultHtml(result, zh) {
  const rows = result.rows || [];
  if (!result.columns?.length) {
    return `<div class="mb-empty">${text(zh, "受影响行数", "Rows affected")}: ${result.affected ?? 0} · ${result.elapsedMs ?? 0} ms</div>`;
  }
  return `
    <div class="mb-row">
      <span class="mb-pill">${rows.length} ${text(zh, "行", "rows")}</span>
      <span class="mb-pill">${result.elapsedMs ?? 0} ms</span>
      ${result.hasMore ? `<span class="mb-pill">${text(zh, `只显示前 ${rows.length} 行`, `only the first ${rows.length} are shown`)}</span>` : ""}
    </div>
    <div class="mb-table-wrap">
      <table class="mb-table">
        <thead><tr>${result.columns.map((column) => `<th>${escapeHtml(column.name)}<br><small>${escapeHtml(column.typeName)}</small></th>`).join("")}</tr></thead>
        <tbody>
          ${rows
            .map(
              (row) =>
                `<tr>${row.map((cell) => `<td>${cell === null ? '<span class="mb-empty">NULL</span>' : escapeHtml(cell)}</td>`).join("")}</tr>`,
            )
            .join("")}
        </tbody>
      </table>
    </div>`;
}

// 宿主的原话是 “permission denied: database.schema is not granted”，照它说的那一项提示。
// 数据库服务器的 “Access denied for user …” 是账号或密码不对，不算缺权限。
export function deniedCapability(message) {
  return /permission denied: ([a-z]+(?:\.[a-z]+)*) is not granted/.exec(message)?.[1] || "";
}

function capabilityUse(capability, zh) {
  const uses = {
    "project.write": text(zh, "写入文件", "Writing files"),
    "database.schema": text(zh, "读取数据源和表结构", "Reading data sources and tables"),
    "database.sources": text(zh, "添加数据源", "Adding data sources"),
    "database.query": text(zh, "执行 SQL", "Running SQL"),
    "run.output": text(zh, "输出到 Output 面板", "Writing to the Output panel"),
    clipboard: text(zh, "复制到剪贴板", "Copying to the clipboard"),
    "clipboard.read": text(zh, "读取剪贴板", "Reading the clipboard"),
  };
  return uses[capability] || text(zh, "这个操作", "This action");
}

export function errorMessage(error) {
  const zh = currentZh();
  const message = error instanceof Error ? error.message : String(error);
  const capability = deniedCapability(message);
  if (capability) {
    const use = capabilityUse(capability, zh);
    return text(
      zh,
      `${use}需要 ${capability} 权限，请在 设置 › 插件 › MyBatisX › 权限 中允许`,
      `${use} needs the ${capability} permission. Allow it in Settings › Plugins › MyBatisX › Permissions`,
    );
  }
  if (message.includes("project is not trusted")) {
    return text(zh, "这个项目还没有被信任，信任后再试", "This project is not trusted. Trust it, then try again");
  }
  if (message.includes("clipboard.read (the user refused)")) {
    return text(zh, "没有允许读取剪贴板", "Reading the clipboard was not allowed");
  }
  // SDK 给报错加的英文前缀，后面已经是完整的一句话。
  return message.replace(/^invalid: /, "");
}
