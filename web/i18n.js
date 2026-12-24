export function isZh(locale) {
  return String(locale || "").toLowerCase().startsWith("zh");
}

export function text(isChinese, zh, en) {
  return isChinese ? zh : en;
}

export const TABS = [
  ["mappers", "Mapper 导航", "Mappers"],
  ["codegen", "代码生成", "CodeGen"],
  ["sqllog", "SQL 日志", "SQL Log"],
  ["dynamicsql", "动态 SQL", "Dynamic SQL"],
  ["wrapper", "Wrapper 还原", "Wrapper SQL"],
  ["templates", "模板管理", "Templates"],
];
