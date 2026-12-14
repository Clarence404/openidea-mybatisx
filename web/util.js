export function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

export function errorMessage(error) {
  const message = error instanceof Error ? error.message : String(error);
  // 宿主权限错误是英文协议文本，直接展示会让用户不知道去哪里开启。
  if (/permission denied/i.test(message)) {
    if (/clipboard/i.test(message)) {
      return "未授权剪贴板权限：请在 设置 → 插件 → MyBatisX-R → 权限 中允许 clipboard";
    }
    if (/database/i.test(message)) {
      return "未授权数据库权限：请在 设置 → 插件 → MyBatisX-R → 权限 中允许 database.query";
    }
    if (/run|output/i.test(message)) {
      return "未授权运行输出权限：请在 设置 → 插件 → MyBatisX-R → 权限 中允许 run.output";
    }
    return "未授权所需权限：请在 设置 → 插件 → MyBatisX-R → 权限 中开启";
  }
  return message;
}
