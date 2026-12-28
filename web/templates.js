import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml, redraw, whileSame } from "./util.js";

const state = {
  // 每次刷新加一：刷新之前发出的读取，回复不能算数。
  version: 0,
  loaded: false,
  loading: false,
  error: "",
  items: [],
  active: "entity",
  drafts: {},
  preview: "",
  busy: false,
  // 点过一次“恢复默认”、等着确认的模板。页面在沙盒里，弹不出确认框。
  confirming: "",
};

function draftOf(item) {
  return state.drafts[item.id] ?? item.content;
}

function unsaved(item) {
  return draftOf(item) !== item.content;
}

// 内置模板的注释跟随语言；有没保存的修改时不重新读，免得丢掉。
export function resetTemplates() {
  if (!state.items.some(unsaved)) {
    state.version += 1;
    state.loaded = false;
    state.preview = "";
  }
}

export function renderTemplates(root, appState) {
  if (!state.loaded && !state.loading) {
    loadTemplates(root, appState);
  }
  const zh = appState.isZh;
  const active = state.items.find((item) => item.id === state.active) || state.items[0];
  if (active && state.active !== active.id) state.active = active.id;
  const content = active ? draftOf(active) : "";
  redraw(
    root,
    `
    <div class="mb-split">
      <section class="mb-pane mb-left-pane">
        <div class="mb-card">
          <div class="mb-row mb-between">
            <strong>${text(zh, "模板", "Templates")}</strong>
            <span class="mb-pill">${state.items.length}</span>
          </div>
          ${state.loading ? `<div class="mb-empty">${text(zh, "正在读取模板...", "Loading templates...")}</div>` : ""}
          <div class="mb-template-list">
            ${state.items
              .map(
                (item) => `<button class="mb-tree-row ${item.id === state.active ? "active" : ""}" data-template="${escapeHtml(item.id)}">
                  <span class="mb-tree-label">${escapeHtml(item.label)}</span>
                  <span class="mb-pill mb-unsaved" data-unsaved="${escapeHtml(item.id)}" ${unsaved(item) ? "" : "hidden"}>${text(zh, "未保存", "unsaved")}</span>
                  ${item.custom ? `<span class="mb-pill">${text(zh, "自定义", "custom")}</span>` : ""}
                </button>`,
              )
              .join("")}
          </div>
        </div>
        <div class="mb-card">
          <strong>${text(zh, "可用变量", "Variables")}</strong>
          <div class="mb-variable-list">
            ${[
              ["basePackage", "com.example"],
              ["entityPackage", "entity"],
              ["mapperPackage", "mapper"],
              ["class", "Demo"],
              ["entity", "Demo"],
              ["table", "demo"],
              ["comment", text(zh, "表注释", "table comment")],
              ["idType", text(zh, "主键的 Java 类型", "Java type of the key")],
              ["route", "demo"],
              ["author", text(zh, "作者", "author")],
              ["imports", text(zh, "import 语句", "import statements")],
              ["annotations", text(zh, "类注解", "class annotations")],
              ["fields", text(zh, "字段块", "field block")],
              ["body", text(zh, "XML 内容", "XML body")],
              ["getById", text(zh, "控制器里按主键查询的方法", "controller method that reads by key")],
            ]
              .map(
                ([name, desc]) =>
                  `<div><code>{{${escapeHtml(name)}}}</code><span>${escapeHtml(desc)}</span></div>`,
              )
              .join("")}
          </div>
          <div class="mb-empty">${text(
            zh,
            "模板用于新建文件；已有实体仍按字段做增量合并，不覆盖手写内容。",
            "Templates apply to new files. Existing entities are merged by field and keep handwritten code.",
          )}</div>
        </div>
      </section>
      <section class="mb-pane">
        <div class="mb-card mb-preview-card">
          <div class="mb-row mb-between">
            <strong>${active ? escapeHtml(active.label) : text(zh, "模板编辑", "Template Editor")}</strong>
            <div class="mb-row">
              <button id="tpl-save" class="mb-btn primary" ${!active || state.busy ? "disabled" : ""}>${text(zh, "保存", "Save")}</button>
              <button id="tpl-preview" class="mb-btn" ${!active || state.busy ? "disabled" : ""}>${text(zh, "预览", "Preview")}</button>
              <button id="tpl-reset" class="mb-btn" ${canReset(active) ? "" : "disabled"}>${active && state.confirming === active.id ? text(zh, "再点一次，丢掉修改", "Click again to discard") : text(zh, "恢复默认", "Reset")}</button>
            </div>
          </div>
          ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}
            ${state.items.length ? "" : `<div class="mb-row"><button id="tpl-retry" class="mb-btn">${text(zh, "重试", "Retry")}</button></div>`}</div>` : ""}
          <textarea id="tpl-content" class="mb-textarea mb-template-editor" spellcheck="false" ${!active ? "disabled" : ""}>
${escapeHtml(content)}</textarea>
          ${
            state.preview
              ? `<div class="mb-row mb-between"><strong>${text(zh, "渲染预览", "Rendered Preview")}</strong><span class="mb-pill">${text(zh, "示例变量", "sample values")}</span></div>
                 <pre class="mb-code mb-preview-code">${escapeHtml(state.preview)}</pre>`
              : ""
          }
        </div>
      </section>
    </div>
  `,
  );
  bind(root, appState, active);
}

// 没改过的内置模板没什么可恢复的。
function canReset(active) {
  return Boolean(active) && !state.busy && (active.custom || unsaved(active));
}

async function loadTemplates(root, appState) {
  state.loading = true;
  renderTemplates(root, appState);
  const same = whileSame(() => state.version);
  try {
    const response = await bridge.rpc("templates");
    if (same()) {
      setItems(response.templates || []);
      state.loaded = true;
      state.error = "";
    }
  } catch (error) {
    if (same()) {
      state.error = errorMessage(error);
      state.loaded = true;
    }
  }
  state.loading = false;
  // 等待期间刷新过：重画时会再读一次。
  renderTemplates(root, appState);
}

// 没保存的修改都留着；`done` 是刚保存或恢复的那个，等待期间又改过的也留着。
function setItems(items, done) {
  const old = new Map(state.items.map((item) => [item.id, item]));
  for (const item of items) {
    const before = old.get(item.id);
    const finished = done?.id === item.id && state.drafts[item.id] === done.content;
    if (!before || !unsaved(before) || finished) state.drafts[item.id] = item.content;
  }
  state.items = items;
  if (!items.some((item) => item.id === state.active)) {
    state.active = items[0]?.id || "entity";
  }
}

function bind(root, appState, active) {
  root.querySelectorAll("[data-template]").forEach((button) => {
    button.onclick = () => {
      state.active = button.dataset.template;
      state.preview = "";
      state.error = "";
      state.confirming = "";
      renderTemplates(root, appState);
    };
  });
  const retry = root.querySelector("#tpl-retry");
  if (retry) retry.onclick = () => loadTemplates(root, appState);
  const editor = root.querySelector("#tpl-content");
  editor.oninput = () => {
    if (!active) return;
    state.drafts[active.id] = editor.value;
    root.querySelectorAll("[data-unsaved]").forEach((mark) => {
      if (mark.dataset.unsaved === active.id) mark.hidden = !unsaved(active);
    });
    root.querySelector("#tpl-reset").disabled = !canReset(active);
  };
  const call = (method, params, done) => run(root, appState, active, method, params, done);
  root.querySelector("#tpl-save").onclick = () => {
    const content = draftOf(active);
    call("saveTemplate", { id: active.id, content }, (response) => {
      setItems(response.templates || state.items, { id: active.id, content });
      // 保存后旧预览已不对应新内容，清掉避免误导；需要时重新点击预览即可。
      state.preview = "";
      appState.toast(text(appState.isZh, "模板已保存", "Template saved"));
    });
  };
  root.querySelector("#tpl-preview").onclick = () => {
    call("previewTemplate", { id: active.id, content: draftOf(active) }, (response) => {
      // 等待期间换到了别的模板，这份预览不是它的。
      if (state.active === active.id) state.preview = response.content || "";
    });
  };
  root.querySelector("#tpl-reset").onclick = () => {
    if (state.confirming !== active.id) {
      state.confirming = active.id;
      renderTemplates(root, appState);
      return;
    }
    const content = draftOf(active);
    call("resetTemplate", { id: active.id }, (response) => {
      setItems(response.templates || state.items, { id: active.id, content });
      state.preview = "";
      appState.toast(text(appState.isZh, "已恢复默认模板", "Default template restored"));
    });
  };
}

async function run(root, appState, active, method, params, done) {
  if (state.busy) return;
  state.busy = true;
  state.error = "";
  state.confirming = "";
  renderTemplates(root, appState);
  try {
    done(await bridge.rpc(method, params));
  } catch (error) {
    if (state.active === active.id) state.error = errorMessage(error);
    else appState.toast(errorMessage(error));
  } finally {
    state.busy = false;
    renderTemplates(root, appState);
  }
}
