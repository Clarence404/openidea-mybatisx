import { currentZh, text } from "./i18n.js";

// 宿主给耗时请求 60 秒，页面稍等久一点，才能拿到它的报错。
const TIMEOUT_MS = 65000;

export class BridgeClient {
  constructor(host) {
    this.nextId = 1;
    this.pending = new Map();
    this.listeners = new Set();
    this.host = host || null;
    this.host?.onMessage?.((raw) => this.handleIncoming(raw));
  }

  get hosted() {
    return Boolean(this.host?.postMessage);
  }

  handleIncoming(raw) {
    let message;
    try {
      message = JSON.parse(raw);
    } catch {
      return;
    }
    if (!message || typeof message !== "object") return;
    if (message.op === "rpc-result" && typeof message.id === "number") {
      const pending = this.pending.get(message.id);
      if (!pending) return;
      this.pending.delete(message.id);
      clearTimeout(pending.timer);
      if (message.ok) {
        pending.resolve(message.data);
      } else {
        pending.reject(new Error(message.error || text(currentZh(), "操作失败", "The action failed")));
      }
      return;
    }
    for (const listener of this.listeners) listener(message);
  }

  onPush(listener) {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  rpc(method, params = {}, timeoutMs = TIMEOUT_MS) {
    if (!this.hosted) {
      return Promise.reject(new Error(text(currentZh(), "只能在 OpenIDEA 里使用", "This works inside OpenIDEA only")));
    }
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(text(currentZh(), "插件没有及时回复，请重试", "The plugin did not answer in time. Try again")));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      try {
        this.host.postMessage(JSON.stringify({ op: "rpc", id, method, params }));
      } catch (error) {
        this.pending.delete(id);
        clearTimeout(timer);
        reject(error);
      }
    });
  }

  async requestInit() {
    if (!this.hosted) return null;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        off();
        resolve(null);
      }, TIMEOUT_MS);
      const off = this.onPush((message) => {
        if (message.op === "init") {
          clearTimeout(timer);
          off();
          resolve(message);
        }
      });
      try {
        this.host.postMessage(JSON.stringify({ op: "ready" }));
      } catch {
        clearTimeout(timer);
        off();
        resolve(null);
      }
    });
  }
}

export function applyHostTheme(theme) {
  if (!theme) return;
  document.documentElement.dataset.theme = theme.dark ? "dark" : "light";
  for (const [key, value] of Object.entries(theme.vars || {})) {
    document.documentElement.style.setProperty(key, value);
  }
}

export const bridge = new BridgeClient(window.openidea || null);
