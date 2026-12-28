import { currentZh, setLocale, text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

const host = window.openidea || null;
const app = document.querySelector("#app");

function send(message) {
  host?.postMessage?.(JSON.stringify(message));
}

// 语句开头的空白已去掉，其余各行还带着 XML 里的缩进，显示前对齐。
function dedent(sql) {
  const [first, ...rest] = sql.split("\n");
  const indents = rest.filter((line) => line.trim()).map((line) => line.search(/\S/));
  const cut = indents.length ? Math.min(...indents) : 0;
  return [first, ...rest.map((line) => line.slice(cut))].join("\n");
}

function shortPath(value) {
  const parts = String(value || "").split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || String(value || "");
}

function showToast(message, ms = 1600) {
  const old = document.querySelector(".toast");
  old?.remove();
  const toast = document.createElement("div");
  toast.className = "toast";
  toast.textContent = message;
  document.body.append(toast);
  setTimeout(() => toast.remove(), ms);
}

function render(payload) {
  const zh = setLocale(payload.locale);
  if (payload.error) {
    app.innerHTML = `<div class="empty">${escapeHtml(errorMessage(payload.error))}</div>`;
    return;
  }
  const columns = payload.columns || [];
  const rows = payload.rows || [];
  const affected = payload.affected == null ? "" : text(zh, `影响 ${payload.affected} 行`, `${payload.affected} rows affected`);
  const summary = rows.length ? text(zh, `返回 ${rows.length}${payload.hasMore ? "+" : ""} 行`, `${rows.length}${payload.hasMore ? "+" : ""} rows`) : affected || text(zh, "无数据行", "No rows");
  app.innerHTML = `
    <div class="shell">
      <header class="header">
        <div class="heading">
          <h1 class="title">${escapeHtml(payload.statementId || text(zh, "SQL 查询结果", "SQL results"))}</h1>
          <div class="meta">
            <span class="meta-item" title="${escapeHtml(payload.config || "")}">${text(zh, "配置：", "Configuration: ")}${escapeHtml(shortPath(payload.config))}</span>
            <span>${escapeHtml(summary)}</span>
            <span>${text(zh, "耗时 ", "")}${escapeHtml(payload.elapsedMs || 0)} ms</span>
          </div>
        </div>
        <div class="actions">
          <button class="button" id="copy-sql">${text(zh, "复制 SQL", "Copy SQL")}</button>
          <button class="button primary" id="close">${text(zh, "关闭", "Close")}</button>
        </div>
      </header>
      <details class="sql">
        <summary>${text(zh, "查看执行 SQL", "Show the SQL")}</summary>
        <pre>${escapeHtml(dedent(payload.sql || ""))}</pre>
      </details>
      ${payload.hasMore ? `<div class="notice">${text(zh, "结果超过 100 行，当前仅显示前 100 行。", "More than 100 rows. Only the first 100 are shown.")}</div>` : ""}
      ${columns.length ? `
        <div class="table-wrap">
          <table>
            <thead><tr>${columns.map((column) => `<th title="${escapeHtml(column.type || "")}">${escapeHtml(column.name)}</th>`).join("")}</tr></thead>
            <tbody>${rows.map((row) => `<tr>${columns.map((_, index) => {
              const value = row[index];
              return value == null
                ? '<td><span class="null">NULL</span></td>'
                : `<td title="${escapeHtml(value)}"><span class="cell">${escapeHtml(value)}</span></td>`;
            }).join("")}</tr>`).join("")}</tbody>
          </table>
        </div>
      ` : `<div class="empty">${text(zh, "查询未返回数据行", "The query returned no rows")}</div>`}
    </div>
  `;
  document.querySelector("#close").onclick = () => window.openidea?.dialog?.close?.();
  document.querySelector("#copy-sql").onclick = () => send({ op: "copy-sql", sql: payload.sql || "" });
}

host?.onMessage?.((raw) => {
  let message;
  try { message = JSON.parse(raw); } catch { return; }
  if (message.op === "init") render(message);
  // 没有剪贴板权限时复制不了，等插件说复制好了再提示。
  if (message.op === "copied") showToast(text(currentZh(), "SQL 已复制", "SQL copied"));
  if (message.op === "error") showToast(errorMessage(message.message), 5000);
});

send({ op: "ready" });
