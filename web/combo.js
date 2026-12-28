import { text } from "./i18n.js";
import { escapeHtml } from "./util.js";

// 上千张表时只画前面这些，继续输入就能缩小范围。
const MAX_SHOWN = 200;
// 输入到一半的内容，按输入框 id 记：等到别的回复时页面会重画，重画后接着输。
const typing = new Map();

// 每个词都要出现在名称或说明里，不分大小写；名称以输入开头的排前面。
export function filterItems(items, query) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return items;
  const rank = (item) => (item.value.toLowerCase().startsWith(words[0]) ? 0 : 1);
  return items
    .filter((item) => {
      const full = `${item.value} ${item.detail || ""}`.toLowerCase();
      return words.every((word) => full.includes(word));
    })
    .sort((a, b) => rank(a) - rank(b));
}

export function comboHtml(id, value, placeholder, disabled) {
  return `<div class="mb-combo">
      <input id="${id}" class="mb-input" role="combobox" aria-expanded="false" autocomplete="off" spellcheck="false"
        value="${escapeHtml(value)}" title="${escapeHtml(value)}" placeholder="${escapeHtml(placeholder)}" ${disabled ? "disabled" : ""} />
      <div class="mb-combo-list" role="listbox" hidden></div>
    </div>`;
}

// 点开列出全部，输入即过滤；上下键移动，回车选中，Esc 或点别处还原。
export function bindCombo(input, items, value, zh, onPick) {
  if (!input) return;
  const list = input.parentElement.querySelector(".mb-combo-list");
  let shown = [];
  let active = 0;
  const draw = (query) => {
    const found = filterItems(items, query);
    shown = found.slice(0, MAX_SHOWN);
    active = Math.max(0, query ? 0 : shown.findIndex((item) => item.value === value));
    list.innerHTML =
      shown
        .map(
          (item, index) => `<div class="mb-combo-option ${index === active ? "active" : ""}" role="option" data-index="${index}">
            <span>${escapeHtml(item.value)}</span>${item.detail ? `<small>${escapeHtml(item.detail)}</small>` : ""}
          </div>`,
        )
        .join("") || `<div class="mb-empty">${text(zh, "没有匹配的。", "No match.")}</div>`;
    if (found.length > shown.length) {
      list.innerHTML += `<div class="mb-empty">${text(
        zh,
        `还有 ${found.length - shown.length} 个，继续输入缩小范围。`,
        `${found.length - shown.length} more. Keep typing to narrow down.`,
      )}</div>`;
    }
    list.hidden = false;
    input.setAttribute("aria-expanded", "true");
    move(active);
  };
  const move = (index) => {
    if (!shown.length) return;
    active = (index + shown.length) % shown.length;
    list.querySelectorAll(".mb-combo-option").forEach((row, i) => row.classList.toggle("active", i === active));
    list.querySelector(".mb-combo-option.active")?.scrollIntoView({ block: "nearest" });
  };
  const close = () => {
    typing.delete(input.id);
    list.hidden = true;
    input.setAttribute("aria-expanded", "false");
    input.value = value;
  };
  const pick = (item) => {
    if (!item) return;
    const changed = item.value !== value;
    value = item.value;
    close();
    if (changed) onPick(value);
  };
  const open = () => {
    if (!list.hidden) return;
    input.select();
    draw("");
  };
  input.onfocus = open;
  input.onclick = open;
  input.oninput = () => {
    typing.set(input.id, input.value);
    draw(input.value);
  };
  input.onblur = close;
  input.onkeydown = (event) => {
    // 输入法选词时的回车和方向键不是给列表的。
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (list.hidden) open();
      else move(active + (event.key === "ArrowDown" ? 1 : -1));
    } else if (event.key === "Enter" && !list.hidden) {
      event.preventDefault();
      pick(shown[active]);
    } else if (event.key === "Escape" && !list.hidden) {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  };
  // 用 mousedown：等到 click 时输入框已失去焦点，列表关掉了。
  list.onmousedown = (event) => {
    event.preventDefault();
    const row = event.target.closest(".mb-combo-option");
    if (row) pick(shown[Number(row.dataset.index)]);
  };
  if (typing.has(input.id)) {
    if (document.activeElement !== input) {
      typing.delete(input.id);
      return;
    }
    input.value = typing.get(input.id);
    draw(input.value);
  }
}
