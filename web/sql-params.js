import { currentZh, setLocale, text } from "./i18n.js";
import { errorMessage, escapeHtml, tidySql } from "./util.js";

const host = window.openidea || null;
const app = document.querySelector("#app");

const DRIVER_LABELS = {
  mysql: "MySQL",
  postgres: "PostgreSQL",
  oracle: "Oracle",
  sqlServer: "SQL Server",
  clickhouse: "ClickHouse",
  sqlite: "SQLite",
};

function paramTypeOptions(zh) {
  return [
    { value: "string", label: text(zh, "文本", "Text") },
    { value: "number", label: text(zh, "数字", "Number") },
    { value: "boolean", label: text(zh, "布尔", "Boolean") },
    { value: "array", label: text(zh, "数组", "Array") },
    { value: "null", label: "NULL" },
  ];
}

const PLAY_ICON = `
  <svg class="btn-icon" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M4.25 3.1a.75.75 0 0 1 1.13-.65l7.5 4.4a.75.75 0 0 1 0 1.3l-7.5 4.4A.75.75 0 0 1 4.25 11.9V3.1Z"/>
  </svg>
`;

const CHEVRON_ICON = `
  <svg class="dropdown-chevron" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M4.5 6.25 8 9.75l3.5-3.5"/>
  </svg>
`;

const CHECK_ICON = `
  <svg class="dropdown-check" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M3.5 8.2 6.6 11.3 12.6 4.8"/>
  </svg>
`;

let activeDropdown = null;
let submitForm = null;
let previewSoon = null;
let showPreview = null;
// 宿主最多给 60 秒；插件被中断时不会有回复，稍等久一点就放开按钮，不能一直转。
const TIMEOUT_MS = 65000;
let answerTimer = 0;

function send(message) {
  host?.postMessage?.(JSON.stringify(message));
}

function configName(path) {
  const parts = String(path ?? "").split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || String(path ?? "");
}

function formatEndpoint(config) {
  if (!config) return "";
  const driver = DRIVER_LABELS[config.driver] || config.driver || "Database";
  const hostPart = config.host
    ? `${config.host}${config.port ? `:${config.port}` : ""}`
    : "";
  const segments = [
    `<span class="summary-chip"><span class="summary-dot"></span><span class="summary-strong">${escapeHtml(driver)}</span></span>`,
  ];
  if (hostPart) {
    segments.push(`<span class="summary-sep">·</span><span class="summary-mono">${escapeHtml(hostPart)}</span>`);
  }
  if (config.database) {
    const sep = hostPart ? "/" : "·";
    segments.push(`<span class="summary-sep">${sep}</span><span class="summary-strong summary-mono">${escapeHtml(config.database)}</span>`);
  }
  return segments.join("");
}

function closeActiveDropdown(restoreFocus = false) {
  if (!activeDropdown) return;
  const { trigger, menu } = activeDropdown;
  trigger.setAttribute("aria-expanded", "false");
  menu.remove();
  activeDropdown = null;
  if (restoreFocus) trigger.focus();
}

function positionMenu(trigger, menu) {
  const rect = trigger.getBoundingClientRect();
  const gap = 4;
  const padding = 8;
  const width = Math.max(rect.width, 110);
  menu.style.width = `${width}px`;
  menu.style.left = `${Math.min(rect.left, window.innerWidth - width - padding)}px`;

  const menuHeight = Math.min(menu.scrollHeight, 220);
  const spaceBelow = window.innerHeight - rect.bottom - padding;
  const spaceAbove = rect.top - padding;
  if (spaceBelow < menuHeight && spaceAbove > spaceBelow) {
    menu.style.top = `${Math.max(padding, rect.top - menuHeight - gap)}px`;
  } else {
    menu.style.top = `${rect.bottom + gap}px`;
  }
}

function attachDropdown(trigger, options, initialValue, onChange) {
  let currentValue = initialValue;

  const syncTrigger = () => {
    const selected = options.find((item) => item.value === currentValue) || options[0];
    if (!selected) return;
    currentValue = selected.value;
    trigger.dataset.value = selected.value;
    trigger.title = selected.title || selected.label;
    const textEl = trigger.querySelector(".dropdown-trigger-text");
    if (textEl) textEl.textContent = selected.label;
  };

  const selectValue = (value) => {
    const changed = value !== currentValue;
    currentValue = value;
    syncTrigger();
    closeActiveDropdown(true);
    if (changed) onChange?.(currentValue);
  };

  const openMenu = () => {
    if (activeDropdown?.trigger === trigger) {
      closeActiveDropdown(false);
      return;
    }
    closeActiveDropdown(false);

    const menu = document.createElement("div");
    menu.className = "dropdown-menu";
    menu.setAttribute("role", "listbox");

    let activeIndex = Math.max(
      0,
      options.findIndex((item) => item.value === currentValue),
    );

    const renderOptions = () => {
      menu.innerHTML = options
        .map(
          (item, index) => `
            <button
              type="button"
              class="dropdown-option${item.value === currentValue ? " is-selected" : ""}${index === activeIndex ? " is-active" : ""}"
              role="option"
              aria-selected="${item.value === currentValue ? "true" : "false"}"
              data-index="${index}"
              title="${escapeHtml(item.title || item.label)}"
            >
              <span class="dropdown-option-main">
                <span class="dropdown-option-label">${escapeHtml(item.label)}</span>
                ${item.meta ? `<span class="dropdown-option-meta">${escapeHtml(item.meta)}</span>` : ""}
              </span>
              ${CHECK_ICON}
            </button>
          `,
        )
        .join("");
    };

    const setActive = (nextIndex) => {
      if (!options.length) return;
      activeIndex = (nextIndex + options.length) % options.length;
      menu.querySelectorAll(".dropdown-option").forEach((el, idx) => {
        el.classList.toggle("is-active", idx === activeIndex);
      });
      const activeEl = menu.querySelector(`[data-index="${activeIndex}"]`);
      activeEl?.scrollIntoView({ block: "nearest" });
    };

    renderOptions();
    document.body.append(menu);
    positionMenu(trigger, menu);
    trigger.setAttribute("aria-expanded", "true");

    const selectedEl = menu.querySelector(".dropdown-option.is-selected");
    selectedEl?.scrollIntoView({ block: "nearest" });

    menu.addEventListener("pointermove", (event) => {
      const optionEl = event.target.closest(".dropdown-option");
      if (!optionEl) return;
      const idx = Number(optionEl.dataset.index);
      if (Number.isInteger(idx) && idx !== activeIndex) setActive(idx);
    });

    menu.addEventListener("pointerdown", (event) => {
      // 阻止点击选项时先触发失焦或关闭逻辑。
      event.preventDefault();
      const optionEl = event.target.closest(".dropdown-option");
      if (!optionEl) return;
      const idx = Number(optionEl.dataset.index);
      if (options[idx]) selectValue(options[idx].value);
    });

    activeDropdown = {
      trigger,
      menu,
      move: (delta) => setActive(activeIndex + delta),
      commit: () => {
        if (options[activeIndex]) selectValue(options[activeIndex].value);
      },
    };
  };

  syncTrigger();
  trigger.addEventListener("click", openMenu);
  trigger.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (activeDropdown?.trigger !== trigger) {
        openMenu();
      } else {
        activeDropdown.move(event.key === "ArrowDown" ? 1 : -1);
      }
      return;
    }
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      if (activeDropdown?.trigger === trigger) {
        activeDropdown.commit();
      } else {
        openMenu();
      }
    }
  });

  return {
    get value() {
      return currentValue;
    },
  };
}

function showError(message) {
  const error = document.querySelector("#error");
  if (error) {
    error.textContent = message;
    error.hidden = false;
    error.scrollIntoView({ block: "nearest" });
  }
  setSubmitting(false);
}

function setSubmitting(submitting) {
  const zh = currentZh();
  clearTimeout(answerTimer);
  if (submitting) {
    answerTimer = setTimeout(
      () => showError(text(zh, "没有等到结果，请重试；一直这样就先检查数据库能不能连上。", "No answer came. Try again; if it keeps happening, check that the database can be reached.")),
      TIMEOUT_MS,
    );
  }
  const submit = document.querySelector("#submit");
  if (!submit) return;
  submit.disabled = submitting;
  submit.innerHTML = submitting
    ? `<span class="spinner" aria-hidden="true"></span><span>${text(zh, "执行中…", "Running…")}</span>`
    : `${PLAY_ICON}<span>${text(zh, "运行 SQL", "Run SQL")}</span>`;
}

function render(payload) {
  closeActiveDropdown(false);
  const zh = setLocale(payload.locale);
  const typeOptions = paramTypeOptions(zh);
  const configs = payload.configs || [];
  const params = payload.params || [];
  const hasParams = params.length > 0;
  const tag = String(payload.statementTag || "sql").toLowerCase();
  const sqlPreview = payload.sqlRendered ? tidySql(payload.sqlPreview) : String(payload.sqlPreview || "").trim();
  const renderedLabel = text(zh, "按参数渲染", "Rendered with the parameters");
  const isMac = /mac/i.test(navigator.platform || navigator.userAgent || "");

  const paramsSection = hasParams
    ? `
      <section class="section">
        <div class="section-header">
          <span class="label">${text(zh, "SQL 参数", "SQL parameters")}</span>
          <span class="sub-label">${params.length}</span>
        </div>
        <div class="params-card">
          <div class="params-head">
            <span>${text(zh, "参数名", "Name")}</span>
            <span>${text(zh, "类型", "Type")}</span>
            <span>${text(zh, "参数值", "Value")}</span>
          </div>
          <div class="params-list">
            ${params.map((item) => `
              <div class="param-row" data-name="${escapeHtml(item.name)}" data-type="${escapeHtml(item.type || "string")}">
                <span class="param-name" title="${escapeHtml(item.name)}">${escapeHtml(item.name)}</span>
                <button
                  type="button"
                  class="dropdown-trigger param-type"
                  role="combobox"
                  aria-haspopup="listbox"
                  aria-expanded="false"
                  aria-label="${escapeHtml(item.name)} ${text(zh, "类型", "type")}"
                >
                  <span class="dropdown-trigger-text"></span>
                  ${CHEVRON_ICON}
                </button>
                <input class="input param-value" autocomplete="off" value="${escapeHtml(item.value || "")}" />
              </div>
            `).join("")}
          </div>
        </div>
      </section>
    `
    : "";

  const sqlSection = sqlPreview
    ? `
      <section class="section sql-section">
        <div class="section-header">
          <span class="label">${text(zh, "SQL 预览", "SQL preview")}</span>
          <span class="sub-label" id="preview-label">${!hasParams ? text(zh, "直接执行", "Runs as it is") : payload.sqlRendered ? renderedLabel : text(zh, "填好参数后显示最终 SQL", "Fill in the parameters to see the SQL")}</span>
        </div>
        <pre class="sql-preview" id="preview">${escapeHtml(sqlPreview)}</pre>
      </section>
    `
    : "";

  app.innerHTML = `
    <form class="form" id="form">
      <header class="topbar">
        <div class="statement-meta">
          <span class="method-badge badge-${escapeHtml(tag)}">${escapeHtml(tag)}</span>
          <h1 class="statement-id" title="${escapeHtml(payload.statementId || "SQL")}">${escapeHtml(payload.statementId || "SQL")}</h1>
        </div>
        <span class="param-pill">${hasParams ? text(zh, `${params.length} 个参数`, `${params.length} parameter${params.length === 1 ? "" : "s"}`) : text(zh, "无参数", "No parameters")}</span>
      </header>

      <div class="body" id="body">
        <section class="section">
          <div class="section-header">
            <label class="label" for="config">${text(zh, "连接配置", "Connection")}</label>
            <span class="sub-label">${text(zh, "默认优先 dev", "dev comes first")}</span>
          </div>
          <button
            type="button"
            class="dropdown-trigger"
            id="config"
            role="combobox"
            aria-haspopup="listbox"
            aria-expanded="false"
          >
            <span class="dropdown-trigger-text"></span>
            ${CHEVRON_ICON}
          </button>
          <div class="config-summary" id="config-summary"></div>
        </section>

        ${paramsSection}
        ${sqlSection}

        <div class="notice notice-error" id="error" hidden></div>
      </div>

      <footer class="footer">
        <span class="shortcut">
          <kbd class="kbd">${isMac ? "⌘" : "Ctrl"}</kbd>
          <kbd class="kbd">↵</kbd>
          <span>${text(zh, "运行", "Run")}</span>
        </span>
        <div class="actions">
          <button class="button" type="button" id="cancel">${text(zh, "取消", "Cancel")}</button>
          <button class="button primary" type="button" id="submit">${PLAY_ICON}<span>${text(zh, "运行 SQL", "Run SQL")}</span></button>
        </div>
      </footer>
    </form>
  `;

  const form = document.querySelector("#form");
  const body = document.querySelector("#body");
  const configTrigger = document.querySelector("#config");
  const summary = document.querySelector("#config-summary");
  const error = document.querySelector("#error");

  const defaultConfig = configs.find((item) => item.default) || configs[0];
  const configOptions = configs.map((item) => ({
    value: item.path,
    label: item.name || configName(item.path),
    meta: item.database || "",
    title: item.path,
  }));

  const updateSummary = (path) => {
    const selected = configs.find((item) => item.path === path) || configs[0];
    if (!selected) {
      summary.hidden = true;
      return;
    }
    summary.hidden = false;
    summary.title = selected.path || "";
    summary.innerHTML = formatEndpoint(selected);
  };

  const configDropdown = attachDropdown(
    configTrigger,
    configOptions,
    defaultConfig?.path || "",
    (path) => {
      updateSummary(path);
      previewSoon?.();
    },
  );
  updateSummary(configDropdown.value);

  const paramControls = [];
  const validParamTypes = new Set(typeOptions.map((item) => item.value));
  document.querySelectorAll(".param-row").forEach((row) => {
    const typeTrigger = row.querySelector(".param-type");
    const valueInput = row.querySelector(".param-value");
    const syncType = (kind) => {
      const isNull = kind === "null";
      valueInput.disabled = isNull;
      if (isNull) {
        valueInput.placeholder = "NULL";
      } else if (kind === "boolean") {
        valueInput.placeholder = text(zh, "true / false，留空为 NULL", "true / false, empty for NULL");
      } else if (kind === "array") {
        valueInput.placeholder = text(zh, '如 [1, 2] 或 ["a", "b"]，留空为 NULL', '[1, 2] or ["a", "b"], empty for NULL');
      } else if (kind === "number") {
        valueInput.placeholder = text(zh, "数字，留空为 NULL", "A number, empty for NULL");
      } else {
        valueInput.placeholder = text(zh, "留空为 NULL", "Empty for NULL");
      }
    };
    const initialType = validParamTypes.has(row.dataset.type) ? row.dataset.type : "string";
    const typeDropdown = attachDropdown(
      typeTrigger,
      typeOptions,
      initialType,
      (kind) => {
        syncType(kind);
        previewSoon?.();
      },
    );
    syncType(typeDropdown.value);
    paramControls.push({ name: row.dataset.name, typeDropdown, valueInput });
    valueInput.addEventListener("input", () => previewSoon?.());
  });

  const formValues = () =>
    Object.fromEntries(
      paramControls.map((control) => [
        control.name,
        { type: control.typeDropdown.value, value: control.valueInput.value },
      ]),
    );
  const request = (op) => ({
    op,
    path: payload.path,
    statementId: payload.statementId,
    config: configDropdown.value,
    params: formValues(),
  });

  // 边填边看最终的 SQL：停一下再发，不必每个字都渲染一次。
  let previewTimer;
  previewSoon = () => {
    if (!hasParams) return;
    clearTimeout(previewTimer);
    previewTimer = setTimeout(() => send(request("preview")), 150);
  };
  showPreview = ({ sql, message }) => {
    const label = document.querySelector("#preview-label");
    const pre = document.querySelector("#preview");
    if (!label || !pre) return;
    // 填到一半不合法：说明原因，上一次的 SQL 变淡。
    const ok = sql !== undefined;
    label.textContent = ok ? renderedLabel : errorMessage(message);
    label.classList.toggle("sub-label-error", !ok);
    pre.classList.toggle("stale", !ok);
    if (ok) pre.textContent = tidySql(sql);
  };

  body.addEventListener("scroll", () => closeActiveDropdown(false), { passive: true });
  document.querySelector(".params-list")?.addEventListener("scroll", () => closeActiveDropdown(false), { passive: true });
  document.querySelector("#cancel").onclick = () => window.openidea?.dialog?.close?.();

  if (hasParams) {
    document.querySelector(".param-value")?.focus();
  } else {
    document.querySelector("#submit")?.focus();
  }

  // 页面在不允许提交表单的沙盒里（没有 allow-forms），submit 事件不会触发，只能靠点击。
  submitForm = () => {
    if (document.querySelector("#submit")?.disabled) return;
    closeActiveDropdown(false);
    error.hidden = true;
    setSubmitting(true);
    send(request("submit"));
  };
  document.querySelector("#submit").onclick = () => submitForm();
  // 单行输入框里按回车也会触发表单提交，同样被沙盒拦下。
  form.onkeydown = (event) => {
    // 输入法选词时的回车不是提交。
    if (event.key !== "Enter" || event.ctrlKey || event.metaKey || event.isComposing || event.keyCode === 229) return;
    if (!event.target.classList?.contains("param-value")) return;
    event.preventDefault();
    submitForm();
  };
}

document.addEventListener("pointerdown", (event) => {
  if (!activeDropdown) return;
  if (
    activeDropdown.trigger.contains(event.target) ||
    activeDropdown.menu.contains(event.target)
  ) {
    return;
  }
  closeActiveDropdown(false);
});

window.addEventListener("resize", () => closeActiveDropdown(false));

window.addEventListener("keydown", (event) => {
  if (activeDropdown) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeActiveDropdown(true);
      return;
    }
    if (event.key === "Tab") {
      closeActiveDropdown(false);
    }
  }
  if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
    if (submitForm) {
      event.preventDefault();
      submitForm();
    }
  }
});

host?.onMessage?.((raw) => {
  let message;
  try { message = JSON.parse(raw); } catch { return; }
  if (message.op === "init") render(message);
  if (message.op === "preview") showPreview?.(message);
  if (message.op === "error") {
    showError(message.message ? errorMessage(message.message) : text(currentZh(), "执行失败", "Failed"));
  }
  if (message.op === "success") {
    window.openidea?.dialog?.close?.();
  }
});

send({ op: "ready" });
