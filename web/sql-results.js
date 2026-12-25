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

function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function shortPath(value) {
  const parts = String(value || "").split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || String(value || "");
}

function showToast(message) {
  const old = document.querySelector(".toast");
  old?.remove();
  const toast = document.createElement("div");
  toast.className = "toast";
  toast.textContent = message;
  document.body.append(toast);
  setTimeout(() => toast.remove(), 1600);
}

function render(payload) {
  const columns = payload.columns || [];
  const rows = payload.rows || [];
  const affected = payload.affected == null ? "" : `影响 ${payload.affected} 行`;
  const summary = rows.length ? `返回 ${rows.length}${payload.hasMore ? "+" : ""} 行` : affected || "无数据行";
  app.innerHTML = `
    <div class="shell">
      <header class="header">
        <div class="heading">
          <h1 class="title">${escapeHtml(payload.statementId || "SQL 查询结果")}</h1>
          <div class="meta">
            <span class="meta-item" title="${escapeHtml(payload.config || "")}">配置：${escapeHtml(shortPath(payload.config))}</span>
            <span>${escapeHtml(summary)}</span>
            <span>耗时 ${escapeHtml(payload.elapsedMs || 0)} ms</span>
          </div>
        </div>
        <div class="actions">
          <button class="button" id="copy-sql">复制 SQL</button>
          <button class="button primary" id="close">关闭</button>
        </div>
      </header>
      <details class="sql">
        <summary>查看执行 SQL</summary>
        <pre>${escapeHtml(dedent(payload.sql || ""))}</pre>
      </details>
      ${payload.hasMore ? '<div class="notice">结果超过 100 行，当前仅显示前 100 行。</div>' : ""}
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
      ` : '<div class="empty">查询未返回数据行</div>'}
    </div>
  `;
  document.querySelector("#close").onclick = () => window.openidea?.dialog?.close?.();
  document.querySelector("#copy-sql").onclick = () => {
    send({ op: "copy-sql", sql: payload.sql || "" });
    showToast("SQL 已复制");
  };
}

host?.onMessage?.((raw) => {
  let message;
  try { message = JSON.parse(raw); } catch { return; }
  if (message.op === "init") render(message);
});

send({ op: "ready" });
