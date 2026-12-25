import { currentZh, text } from "./i18n.js";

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
