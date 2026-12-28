//! SQL 语言注入：让 XML 语句体与 `@Select` 等注解里的 SQL 获得语法高亮。
use openidea_plugin::language_features::{Document, Injection, Injections};

use crate::java::parse_java;
use crate::text::Lines;
use crate::xml::{parse_mapper, sql_ranges};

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
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for stmt in &xml.statements {
        // 动态标签之间的纯文本才是 SQL，标签本身留给 XML。
        push_sql(text, stmt.start, stmt.end, &lines, &mut out);
    }
    out
}

/// 注入按“标签之间的文本”切分：动态标签内的 SQL 同样需要高亮。
fn push_sql(text: &str, from: usize, to: usize, lines: &Lines, out: &mut Vec<Injection>) {
    for (start, end) in sql_ranges(&text[from..to]) {
        // 逗号、括号之类的零碎不用高亮。
        if text[from + start..from + end].trim().len() > 4 {
            out.push(Injection {
                range: lines.range(from + start, from + end),
                language: "sql".into(),
            });
        }
    }
}

fn java_injections(text: &str) -> Vec<Injection> {
    let Some(java) = parse_java(text) else {
        return Vec::new();
    };
    let lines = Lines::new(text);
    let mut out = Vec::new();
    for method in &java.methods {
        let Some((_, ann)) = method.sql_annotation() else {
            continue;
        };
        let dynamic = ann.args.contains("<script>");
        for (start, end) in ann.value_literals() {
            if dynamic {
                push_sql(text, start, end, &lines, &mut out);
            } else if !text[start..end].trim().is_empty() {
                // 普通 SQL 里的 `<` 是小于号，不能当成标签。
                out.push(Injection {
                    range: lines.range(start, end),
                    language: "sql".into(),
                });
            }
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
