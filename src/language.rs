//! 语言特性：MyBatis XML / SQL 格式化与文档符号。
use openidea_plugin::language_features::{
    Document, DocumentSymbol, FormatOptions, LanguageFeatures,
};
use openidea_plugin::{Error, Range, TextEdit, text};

use crate::features;
use crate::format::format_sql;
use crate::xml::parse_mapper;

#[derive(Default)]
pub struct MybatisLanguage;

impl LanguageFeatures for MybatisLanguage {
    fn format(
        &mut self,
        doc: &Document,
        range: Option<Range>,
        _options: FormatOptions,
    ) -> Result<Vec<TextEdit>, Error> {
        match doc.language.as_str() {
            "sql" => {
                let target = range.unwrap_or_else(|| {
                    Range::new(
                        Default::default(),
                        text::position(&doc.text, doc.text.len()),
                    )
                });
                let Some(start) = text::offset(&doc.text, target.start) else {
                    return Ok(Vec::new());
                };
                let Some(end) = text::offset(&doc.text, target.end) else {
                    return Ok(Vec::new());
                };
                let source = &doc.text[start..end];
                let formatted = format_sql(source);
                if formatted == source {
                    return Ok(Vec::new());
                }
                Ok(vec![TextEdit {
                    range: target,
                    text: formatted,
                }])
            }
            "xml" => Ok(format_mapper_xml(doc)),
            _ => Ok(Vec::new()),
        }
    }

    fn document_symbols(&mut self, doc: &Document) -> Vec<DocumentSymbol> {
        match doc.language.as_str() {
            "java" => features::java_symbols(doc),
            "xml" => features::xml_symbols(doc),
            _ => Vec::new(),
        }
    }
}

/// 只格式化语句内部的 SQL 文本，保留 XML 标签与动态标签。
pub fn format_mapper(text: &str) -> Vec<TextEdit> {
    let doc = Document {
        path: String::new(),
        language: "xml".into(),
        version: 0,
        text: text.to_owned(),
    };
    format_mapper_xml(&doc)
}

/// 只改语句里的 SQL 关键字大小写，换行和缩进保持原样。
fn format_mapper_xml(doc: &Document) -> Vec<TextEdit> {
    let Some(xml) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let mut edits = Vec::new();
    for stmt in &xml.statements {
        for (start, end) in sql_ranges(&doc.text[stmt.start..stmt.end]) {
            let (start, end) = (stmt.start + start, stmt.start + end);
            let source = &doc.text[start..end];
            let formatted = crate::format::uppercase_sql(source);
            if formatted != source {
                edits.push(TextEdit {
                    range: crate::text::range(&doc.text, start, end),
                    text: formatted,
                });
            }
        }
    }
    edits
}

/// 标签之间的 SQL 文本；标签、注释和 CDATA 的边界不算。
fn sql_ranges(body: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let rest = &body[at..];
        if let Some(inner) = rest.strip_prefix("<![CDATA[") {
            let from = at + "<![CDATA[".len();
            let len = inner.find("]]>").unwrap_or(inner.len());
            out.push((from, from + len));
            at = (from + len + 3).min(body.len());
        } else if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(body.len(), |i| at + i + 3);
        } else if rest.starts_with('<') {
            let mut quote = None;
            let close = rest.char_indices().find(|&(_, c)| {
                match (quote, c) {
                    (Some(q), c) if c == q => quote = None,
                    (None, '"' | '\'') => quote = Some(c),
                    (None, '>') => return true,
                    _ => {}
                }
                false
            });
            at = close.map_or(body.len(), |(i, _)| at + i + 1);
        } else {
            let end = rest.find('<').map_or(body.len(), |i| at + i);
            out.push((at, end));
            at = end;
        }
    }
    out.retain(|&(start, end)| !body[start..end].trim().is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::language_features::{Document, FormatOptions, LanguageFeatures};

    #[test]
    fn formats_sql_without_rewriting_mapper_tags() {
        let source = "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">select id from demo where id = #{id}</select></mapper>";
        let edits = format_mapper(source);
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.contains("SELECT"));
        assert!(edits[0].text.contains("#{id}"));
        let start = openidea_plugin::text::offset(source, edits[0].range.start).unwrap();
        let end = openidea_plugin::text::offset(source, edits[0].range.end).unwrap();
        assert_eq!(
            &source[..start],
            "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">"
        );
        assert_eq!(&source[end..], "</select></mapper>");
    }

    #[test]
    fn formats_plain_sql_and_keeps_placeholders() {
        let doc = Document {
            path: "/project/demo.sql".into(),
            language: "sql".into(),
            version: 1,
            text: "select id from demo where id = #{id}".into(),
        };
        let options = FormatOptions {
            tab_size: 4,
            insert_spaces: true,
        };
        let edits = MybatisLanguage.format(&doc, None, options).unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].text.starts_with("SELECT"));
        assert!(edits[0].text.contains("#{id}"));
    }

    #[test]
    fn formats_mapper_with_chinese_comment_without_panicking() {
        let source = "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">select id from demo <!-- 已检查高风险站点 --></select></mapper>";
        let edits = format_mapper(source);
        assert_eq!(edits.len(), 1);
    }

    #[test]
    fn mapper_formatting_keeps_layout_tags_and_literals() {
        let source = "<mapper namespace=\"a.M\">\n    <select id=\"x\">\n        select *\n        from t where a = 'and or' <!-- and -->\n        <if test=\"a > 1 and b\">\n            and b <![CDATA[ < 1 and c ]]>\n        </if>\n    </select>\n</mapper>";
        let mut out = source.to_owned();
        for edit in format_mapper(source).iter().rev() {
            let start = openidea_plugin::text::offset(source, edit.range.start).unwrap();
            let end = openidea_plugin::text::offset(source, edit.range.end).unwrap();
            out.replace_range(start..end, &edit.text);
        }
        assert_eq!(
            out,
            "<mapper namespace=\"a.M\">\n    <select id=\"x\">\n        SELECT *\n        FROM t WHERE a = 'and or' <!-- and -->\n        <if test=\"a > 1 and b\">\n            AND b <![CDATA[ < 1 AND c ]]>\n        </if>\n    </select>\n</mapper>"
        );
    }
}
