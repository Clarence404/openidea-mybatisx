import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { currentSourceId, errorMessage, escapeHtml, hasSource, redraw, resultHtml, sourceOptionsHtml } from "./util.js";

export function renderSqlLog(root, state) {
  const zh = state.isZh;
  const log = state.log;
  const snapshot = state.snapshot;
  log.sourceId = currentSourceId(snapshot.connectedSources, log.sourceId);
  redraw(
    root,
    `
    <div class="mb-card">
      <div class="mb-row">
        <input id="sql-ignored" class="mb-input" style="flex:1" value="${escapeHtml(log.ignored)}"
          placeholder="${escapeHtml(text(zh, "忽略表名（逗号分隔，如 sys_log）", "Ignore tables (comma-separated)"))}" />
        <button class="mb-btn primary" data-action="restore">${text(zh, "还原可执行 SQL", "Restore SQL")}</button>
        <button class="mb-btn" data-action="clipboard">${text(zh, "从剪贴板导入", "From Clipboard")}</button>
        <button class="mb-btn" data-action="refresh-sources">${text(zh, "刷新数据源", "Refresh Sources")}</button>
        ${sourceOptions(snapshot, log.sourceId, zh)}
        <button class="mb-btn" data-action="copy-all">${text(zh, "复制全部", "Copy All")}</button>
        <button class="mb-btn" data-action="output">${text(zh, "输出到 Output", "Send to Output")}</button>
      </div>
      <div id="sql-summary"></div>
      <textarea id="sql-log-input" class="mb-textarea"
        placeholder="${escapeHtml(text(zh, "粘贴 MyBatis Preparing / Parameters 日志...", "Paste MyBatis Preparing / Parameters log here..."))}">
${escapeHtml(log.raw)}</textarea>
      <div id="sql-results"></div>
    </div>
  `,
  );

  const input = root.querySelector("#sql-log-input");
  const ignored = root.querySelector("#sql-ignored");
  input.oninput = () => {
    log.raw = input.value;
  };
  ignored.oninput = () => {
    log.ignored = ignored.value;
  };

  const restore = async () => {
    showEntries(log, await bridge.rpc("convertSqlLog", { log: log.raw, ignoredTables: log.ignored }));
    draw();
  };

  const draw = () => {
    root.querySelector("#sql-summary").innerHTML = summaryHtml(log.summary, zh) + parseErrorsHtml(log.parseErrors, zh);
    redraw(root.querySelector("#sql-results"), entriesHtml(log, zh));
  };

  root.onclick = async (event) => {
    const action = event.target.closest("[data-action]")?.dataset.action;
    if (action) {
      try {
        if (action === "restore") {
          await restore();
        } else if (action === "clipboard") {
          const response = await bridge.rpc("readClipboardLog", {
            ignoredTables: ignored.value,
          });
          log.raw = response.raw || "";
          showEntries(log, response);
          root.querySelector("#sql-log-input").value = log.raw;
          draw();
        } else if (action === "refresh-sources") {
          await state.refresh(text(zh, "数据源已刷新", "Sources refreshed"));
        } else if (action === "copy-all") {
          await copyAll(log, state);
        } else if (action === "output") {
          await sendAllToOutput(log, state);
        }
      } catch (error) {
        state.toast(errorMessage(error));
      }
      return;
    }
    const button = event.target.closest("[data-entry-action]");
    if (!button) return;
    const index = Number(button.dataset.index);
    const entry = log.entries[index];
    if (!entry) return;
    // 等待期间可能还原了别的日志：结果和报错都记在这一批语句自己名下。
    const { results, errors, running } = log;
    try {
      if (button.dataset.entryAction === "copy") {
        await bridge.rpc("copyText", { text: `${entry.executableSql};` });
        state.toast(text(zh, "已复制 SQL", "SQL copied"));
      } else if (button.dataset.entryAction === "run") {
        if (!hasSource(log.sourceId)) throw new Error(text(zh, "请选择数据源", "Choose a data source"));
        running[index] = true;
        delete results[index];
        delete errors[index];
        draw();
        results[index] = await bridge.rpc("executeSql", {
          sourceId: log.sourceId,
          sql: entry.executableSql,
          maxRows: 100,
        });
      } else if (button.dataset.entryAction === "console") {
        if (!hasSource(log.sourceId)) throw new Error(text(zh, "请选择数据源", "Choose a data source"));
        await bridge.rpc("openInDbConsole", {
          sourceId: log.sourceId,
          sql: entry.executableSql,
        });
        state.toast(text(zh, "已在查询控制台打开", "Opened in Query Console"));
      } else if (button.dataset.entryAction === "output") {
        await bridge.rpc("sendToOutput", {
          channel: "MyBatisX SQL Log",
          text: `${entry.executableSql};`,
          clear: false,
        });
        state.toast(text(zh, "已输出到 Output", "Sent to Output"));
      }
    } catch (error) {
      errors[index] = errorMessage(error);
    }
    if (button.dataset.entryAction === "run") delete running[index];
    else if (!errors[index]) return;
    draw();
  };

  const sourceSelect = root.querySelector("#sql-source");
  if (sourceSelect) {
    sourceSelect.onchange = () => {
      log.sourceId = sourceSelect.value;
    };
  }
  draw();
  if (log.fresh) {
    log.fresh = false;
    restore().catch((error) => state.toast(errorMessage(error)));
  }
}

// 编辑器里的命令送来的日志，画出来后马上还原。
export function openLog(log, raw) {
  showEntries(log, {});
  Object.assign(log, { raw, fresh: true });
}

function showEntries(log, response) {
  log.entries = response.entries || [];
  log.summary = response.summary || null;
  log.parseErrors = response.errors || [];
  log.results = {};
  log.errors = {};
  log.running = {};
}

function sourceOptions(snapshot, current, zh) {
  if (!snapshot.connectedSources.length) return "";
  return `
    <select id="sql-source" class="mb-select">
      ${sourceOptionsHtml(snapshot.connectedSources, current, zh, (source) => `${source.name} (${source.driver})`)}
    </select>`;
}

function parseErrorsHtml(errors, zh) {
  if (!errors?.length) return "";
  return `<div class="mb-error-box">${errors.map((error) => escapeHtml(error)).join("<br>")}</div>`;
}

function summaryHtml(summary, zh) {
  if (!summary?.total) return "";
  return `<span class="mb-pill">${text(zh, "共", "Total")} ${summary.total} · SEL ${summary.selectCount} · INS ${summary.insertCount} · UPD ${summary.updateCount} · DEL ${summary.deleteCount}</span>`;
}

function entriesHtml(log, zh) {
  if (!log.entries.length) {
    return `<div class="mb-empty">${text(zh, "还原后将在这里显示可执行 SQL。", "Restored statements appear here.")}</div>`;
  }
  return log.entries
    .map((entry, index) => {
      const result = log.results[index];
      const error = log.errors[index];
      const writes = ["insert", "update", "delete"].includes(entry.kind);
      return `
        <div class="mb-sql-entry">
          <div class="mb-row mb-between">
            <div class="mb-row">
              <span class="mb-pill">#${index + 1}</span>
              <span class="mb-kind">${escapeHtml(entry.kind || "sql")}</span>
            </div>
            <div class="mb-row">
              <button class="mb-btn" data-entry-action="copy" data-index="${index}">${text(zh, "复制 SQL", "Copy SQL")}</button>
              <button class="mb-btn primary" data-entry-action="run" data-index="${index}" ${writes || log.running[index] ? "disabled" : ""}
                title="${writes ? escapeHtml(text(zh, "写语句请在查询控制台里执行", "Run statements that write from the Console")) : ""}">${log.running[index] ? text(zh, "执行中...", "Running...") : text(zh, "执行 SQL", "Run on DB")}</button>
              <button class="mb-btn" data-entry-action="console" data-index="${index}">${text(zh, "查询控制台", "Console")}</button>
              <button class="mb-btn" data-entry-action="output" data-index="${index}">${text(zh, "输出到 Output", "Send to Output")}</button>
            </div>
          </div>
          <pre class="mb-code">${escapeHtml(entry.executableSql)}</pre>
          ${
            entry.rawParameters
              ? `<details><summary class="mb-empty">${text(zh, "原始参数", "Raw parameters")}</summary><pre class="mb-code">${escapeHtml(entry.rawParameters)}</pre></details>`
              : ""
          }
          ${error ? `<div class="mb-error-box">${escapeHtml(error)}</div>` : ""}
          ${result ? resultHtml(result, zh) : ""}
        </div>`;
    })
    .join("");
}

async function copyAll(log, state) {
  if (!log.entries.length) return;
  await bridge.rpc("copyText", {
    text: log.entries.map((entry) => `${entry.executableSql};`).join("\n\n"),
  });
  state.toast(text(state.isZh, "已复制全部 SQL", "Copied all SQL"));
}

async function sendAllToOutput(log, state) {
  if (!log.entries.length) return;
  await bridge.rpc("sendToOutput", {
    channel: "MyBatisX SQL Log",
    text: log.entries.map((entry, index) => `-- #${index + 1}\n${entry.executableSql};`).join("\n\n"),
    clear: true,
  });
  state.toast(text(state.isZh, "已输出到 Output", "Sent to Output"));
}
