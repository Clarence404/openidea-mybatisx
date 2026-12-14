//! SQL 语言注入：让 XML 语句体与 `@Select` 等注解里的 SQL 获得语法高亮。
use openidea_plugin::language_features::{Document, Injection, Injections};

use crate::java::parse_java;
use crate::text::range;
use crate::xml::parse_mapper;

#[derive(Default)]
pub struct MybatisInjections;

impl Injections for MybatisInjections {
    fn injections(&mut self, doc: &Document) -> Vec<Injection> {
        match doc.language.as_str() {
            "xml" => xml_injections(&doc.text),
            "java" => java_injections(&doc.text),
            _ => Vec::new(),
        }
    }
}

fn xml_injections(text: &str) -> Vec<Injection> {
    let Some(xml) = parse_mapper(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for stmt in &xml.statements {
        let Some(open_end) = text[stmt.start..stmt.end]
            .find('>')
            .map(|i| stmt.start + i + 1)
        else {
            continue;
        };
        let Some(close) = text[stmt.start..stmt.end]
            .rfind("</")
            .map(|i| stmt.start + i)
        else {
            continue;
        };
        if open_end >= close {
            continue;
        }
        // 动态标签之间的纯文本才是 SQL，标签本身留给 XML。
        for (start, end) in sql_blocks(&text[open_end..close]) {
            if end > start {
                out.push(Injection {
                    range: range(text, open_end + start, open_end + end),
                    language: "sql".into(),
                });
            }
        }
    }
    out
}

/// 注入按“标签之间的文本”切分：动态标签内的 SQL 同样需要高亮。
fn sql_blocks(body: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < body.len() {
        // 按字节下标扫描时必须先判断当前字节是不是 ASCII '<'，否则中文等
        // 多字节字符的中间位置会被当成切片起点，触发 UTF-8 边界 panic。
        if body.as_bytes()[i] == b'<' {
            if start < i {
                out.push((start, i));
            }
            if let Some(end) = body[i..].find('>') {
                i += end + 1;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    if start < body.len() {
        out.push((start, body.len()));
    }
    out.retain(|(start, end)| body[*start..*end].trim().len() > 4);
    out
}

fn java_injections(text: &str) -> Vec<Injection> {
    let Some(java) = parse_java(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for method in &java.methods {
        let Some((_, ann)) = method.sql_annotation() else {
            continue;
        };
        // 只注入第一个字符串字面量，`<script>` 等拼接交给后续扩展。
        let body = &text[ann.start..ann.end];
        let Some(open) = body.find('"') else { continue };
        let Some(close) = body[open + 1..].find('"') else {
            continue;
        };
        let start = ann.start + open + 1;
        let end = start + close;
        if end > start {
            out.push(Injection {
                range: range(text, start, end),
                language: "sql".into(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(language: &str, text: &str) -> Document {
        Document {
            path: format!("/project/demo.{language}"),
            language: language.into(),
            version: 1,
            text: text.into(),
        }
    }

    #[test]
    fn injects_sql_into_plain_and_dynamic_statements() {
        let text = "<mapper namespace=\"x.DemoMapper\"><select id=\"a\">SELECT 1 FROM t</select><select id=\"b\"><if test=\"id != null\">SELECT 2 FROM t</if></select></mapper>";
        let found = MybatisInjections.injections(&doc("xml", text));
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|i| i.language == "sql"));
    }

    #[test]
    fn injects_sql_into_select_annotation() {
        let text = "@Mapper interface DemoMapper { @Select(\"SELECT * FROM demo\") java.util.List<Object> find(); }";
        let found = MybatisInjections.injections(&doc("java", text));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].language, "sql");
    }

    #[test]
    fn injects_sql_with_chinese_comment_without_panicking() {
        let text = "<mapper namespace=\"x.DemoMapper\"><select id=\"a\">SELECT 1 FROM t <!-- 已检查高风险的站点 --></select></mapper>";
        let found = MybatisInjections.injections(&doc("xml", text));
        assert!(!found.is_empty());
    }
}
