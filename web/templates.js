import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

const state = {
  loaded: false,
  loading: false,
  error: "",
  items: [],
  active: "entity",
  drafts: {},
  preview: "",
  busy: false,
};

// 内置模板的注释跟随语言；有没保存的修改时不重新读，免得丢掉。
export function resetTemplates() {
  const edited = state.items.some((item) => (state.drafts[item.id] ?? item.content) !== item.content);
  if (!edited) {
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
  const content = active ? state.drafts[active.id] ?? active.content : "";
  root.innerHTML = `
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
              ["mapperPackage", "mapper"],
              ["class", "Demo"],
              ["entity", "Demo"],
              ["table", "demo"],
              ["route", "demo"],
              ["author", text(zh, "作者", "author")],
              ["imports", text(zh, "import 语句", "import statements")],
              ["annotations", text(zh, "类注解", "class annotations")],
              ["fields", text(zh, "字段块", "field block")],
              ["body", text(zh, "XML 内容", "XML body")],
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
              <button id="tpl-reset" class="mb-btn" ${!active || state.busy ? "disabled" : ""}>${text(zh, "恢复默认", "Reset")}</button>
            </div>
          </div>
          ${state.error ? `<div class="mb-error-box">${escapeHtml(state.error)}</div>` : ""}
          <textarea id="tpl-content" class="mb-textarea mb-template-editor" spellcheck="false" ${!active ? "disabled" : ""}>${escapeHtml(content)}</textarea>
          ${
            state.preview
              ? `<div class="mb-row mb-between"><strong>${text(zh, "渲染预览", "Rendered Preview")}</strong><span class="mb-pill">${text(zh, "示例变量", "sample values")}</span></div>
                 <pre class="mb-code mb-preview-code">${escapeHtml(state.preview)}</pre>`
              : ""
          }
        </div>
      </section>
    </div>
  `;
  bind(root, appState, active);
}

async function loadTemplates(root, appState) {
  state.loading = true;
  renderTemplates(root, appState);
  try {
    const response = await bridge.rpc("templates");
    setItems(response.templates || []);
    state.loaded = true;
    state.error = "";
  } catch (error) {
    state.error = errorMessage(error);
    state.loaded = true;
  } finally {
    state.loading = false;
    renderTemplates(root, appState);
  }
}

function setItems(items) {
  state.items = items;
  state.drafts = {};
  for (const item of items) state.drafts[item.id] = item.content;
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
      renderTemplates(root, appState);
    };
  });
  const editor = root.querySelector("#tpl-content");
  if (editor) {
    editor.oninput = () => {
      if (active) state.drafts[active.id] = editor.value;
    };
  }
  const save = root.querySelector("#tpl-save");
  if (save) {
    save.onclick = async () => {
      if (!active) return;
      state.busy = true;
      state.error = "";
      try {
        const response = await bridge.rpc("saveTemplate", {
          id: active.id,
          content: state.drafts[active.id] ?? active.content,
        });
        setItems(response.templates || state.items);
        // 保存后旧预览已不对应新内容，清掉避免误导；需要时重新点击预览即可。
        state.preview = "";
        appState.toast(text(appState.isZh, "模板已保存", "Template saved"));
      } catch (error) {
        state.error = errorMessage(error);
      } finally {
        state.busy = false;
        renderTemplates(root, appState);
      }
    };
  }
  const preview = root.querySelector("#tpl-preview");
  if (preview) {
    preview.onclick = async () => {
      if (!active) return;
      state.busy = true;
      state.error = "";
      try {
        const response = await bridge.rpc("previewTemplate", {
          id: active.id,
          content: state.drafts[active.id] ?? active.content,
        });
        state.preview = response.content || "";
      } catch (error) {
        state.error = errorMessage(error);
      } finally {
        state.busy = false;
        renderTemplates(root, appState);
      }
    };
  }
  const reset = root.querySelector("#tpl-reset");
  if (reset) {
    reset.onclick = async () => {
      if (!active) return;
      state.busy = true;
      state.error = "";
      try {
        const response = await bridge.rpc("resetTemplate", { id: active.id });
        setItems(response.templates || state.items);
        state.preview = "";
        appState.toast(text(appState.isZh, "已恢复默认模板", "Default template restored"));
      } catch (error) {
        state.error = errorMessage(error);
      } finally {
        state.busy = false;
        renderTemplates(root, appState);
      }
    };
  }
}
