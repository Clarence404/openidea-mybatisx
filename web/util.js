import { currentZh, text } from "./i18n.js";

// 见过的数据源 id 对应的名称：连接或断开后 id 会变，名称不变。
const sourceNames = new Map();

// 界面上显示哪个数据源，就执行到哪个：id 失效时按名称找回同一个，找不到就要求重新选，不悄悄换成别的。
export function currentSourceId(sources, sourceId) {
  for (const source of sources) sourceNames.set(source.sourceId, source.name);
  if (!sourceId) return sources[0]?.sourceId || "";
  if (sources.some((source) => source.sourceId === sourceId)) return sourceId;
  const name = sourceNames.get(sourceId);
  return sources.find((source) => source.name === name)?.sourceId || CHOOSE_AGAIN;
}

// 和“还没选过”（空）区分开，否则下一次绘制又会自动选中第一个。
export const CHOOSE_AGAIN = "?";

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

export function errorMessage(error) {
  const zh = currentZh();
  const message = error instanceof Error ? error.message : String(error);
  // 宿主的权限错误只写了缺哪项权限，这里告诉用户去哪里开启。
  if (/permission denied/i.test(message)) {
    if (/clipboard/i.test(message)) {
      return text(zh, "未授权剪贴板权限：请在 设置 → 插件 → MyBatisX → 权限 中允许 clipboard", "The clipboard is not allowed. Allow it in Settings > Plugins > MyBatisX > Permissions");
    }
    if (/database/i.test(message)) {
      return text(zh, "未授权数据库权限：请在 设置 → 插件 → MyBatisX → 权限 中允许 database.query", "Running SQL is not allowed. Allow database.query in Settings > Plugins > MyBatisX > Permissions");
    }
    if (/run|output/i.test(message)) {
      return text(zh, "未授权运行输出权限：请在 设置 → 插件 → MyBatisX → 权限 中允许 run.output", "The Output panel is not allowed. Allow run.output in Settings > Plugins > MyBatisX > Permissions");
    }
    return text(zh, "未授权所需权限：请在 设置 → 插件 → MyBatisX → 权限 中开启", "A permission is missing. Allow it in Settings > Plugins > MyBatisX > Permissions");
  }
  return message;
}
