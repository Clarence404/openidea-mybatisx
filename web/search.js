import { escapeHtml } from "./util.js";

// 几个列表共用的搜索，规则和 IDEA 一样：不分大小写，只看名字；输入里有点号才看全名（包名，或日志里的 Mapper.方法）。
// 拿包名一起找的话，搜 subsc 会列出 com.example.subscription 包里的所有 Mapper，看不出为什么。
export function searchFor(filter) {
  const query = filter.trim().toLowerCase();
  return {
    query,
    full: query.includes("."),
    // 0：以它开头；1：里面有；-1：没有。
    rank: (name) => Math.min(name.toLowerCase().indexOf(query), 1),
  };
}

// 命中的字加底色。只显示 `from` 到 `to` 这一段：按全名找时，包名、类名、方法名各显示各的，命中的可以跨过去。
export function markHtml(name, query, from = 0, to = name.length) {
  const at = query ? name.toLowerCase().indexOf(query) : -1;
  const inside = (index) => Math.min(Math.max(index, from), to);
  const start = at < 0 ? to : inside(at);
  const end = at < 0 ? to : inside(at + query.length);
  const hit = end > start ? `<mark>${escapeHtml(name.slice(start, end))}</mark>` : "";
  return escapeHtml(name.slice(from, start)) + hit + escapeHtml(name.slice(end, to));
}
