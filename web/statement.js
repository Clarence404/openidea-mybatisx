import { bridge } from "./bridge.js";
import { text } from "./i18n.js";
import { errorMessage, escapeHtml } from "./util.js";

// 语句的内容不在快照里：几百个 Mapper 加起来会超过宿主一条消息的上限。显示到哪条才读哪条。
let bodies = new Map();

// 刷新后 XML 可能改过，要重新读。
export function forgetBodies() {
  bodies = new Map();
}

const keyOf = ({ path, id }) => `${path}#${id}`;

export function keepBody(statement, body) {
  bodies.set(keyOf(statement), body);
}

// 代码框的 HTML。没读过的先占位，读到后填进页面上同一条语句的框。
export function bodyHtml(statement, zh, style = "") {
  const key = keyOf(statement);
  const { path, id } = statement;
  const read = bodies;
  const fill = (body) => {
    if (read !== bodies) return;
    for (const box of document.querySelectorAll("[data-body]")) {
      if (box.dataset.body === key) box.textContent = body;
    }
  };
  if (!read.has(key)) {
    read.set(key, text(zh, "正在读取...", "Loading..."));
    bridge.rpc("statementText", { path, id }).then(
      (reply) => {
        read.set(key, reply.text);
        fill(reply.text);
      },
      (error) => {
        // 不记下来，下次显示时再读一次。
        read.delete(key);
        fill(errorMessage(error));
      },
    );
  }
  return `<pre class="mb-code ${style}" data-body="${escapeHtml(key)}">${escapeHtml(read.get(key))}</pre>`;
}
