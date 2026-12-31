//! Alt+Enter 的操作和行号旁的运行按钮。
use crate::project::mappers::{methods_to_write, missing_statements};
use crate::syntax::java::parse_java;
use crate::syntax::text::{Lines, byte_at};
use crate::syntax::xml::parse_mapper;
use openidea_plugin::language_features::{Document as LanguageDocument, GutterAction};
use openidea_plugin::providers::{CodeAction, Document};
use openidea_plugin::{Range, host};

pub fn java_code_actions(doc: &Document, selection: Range) -> Vec<CodeAction> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    if !java.is_mapper() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let byte = byte_at(&doc.text, selection.start).unwrap_or(0);
    let smart = |name: &str| CodeAction {
        title: tr!(
            "MyBatisX: 按方法名生成 SQL",
            "MyBatisX: Generate SQL from the method name"
        ),
        kind: Some("quickfix".into()),
        preferred: true,
        edits: vec![],
        data: Some(format!("smart-sql:{name}")),
    };
    if let Some(crate::codegen::method_name::insert::Target::Bare(start, end)) =
        crate::codegen::method_name::insert::target(&doc.text, &java, byte)
    {
        let name = &doc.text[start..end];
        if crate::codegen::method_name::insert::looks_generable(name) {
            out.push(smart(name));
        }
        return out;
    }
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end);
    if let Some(method) = method {
        if let Some((_, ann)) = method.sql_annotation()
            && ann.args.trim().is_empty()
        {
            out.push(CodeAction {
                title: tr!("MyBatisX: 生成 SQL", "MyBatisX: Generate SQL"),
                kind: Some("quickfix".into()),
                preferred: true,
                edits: vec![],
                data: Some(format!("generate-sql:{}", method.name)),
            });
        }
        // 光标处的抽象方法没有 XML 语句时，一键在 Mapper XML 中补上语句。
        if let Some(project) = host::project_of(&doc.path)
            && methods_to_write(&project, &java)
                .iter()
                .any(|m| m.start == method.start)
        {
            let ids = std::iter::once(method.name.as_str());
            if !missing_statements(&project, &java.fqn, ids).is_empty() {
                if crate::codegen::method_name::insert::looks_generable(&method.name) {
                    out.push(smart(&method.name));
                }
                out.push(CodeAction {
                    title: tr!(
                        "MyBatisX: 在 Mapper XML 中生成语句",
                        "MyBatisX: Generate the statement in the mapper XML"
                    ),
                    kind: Some("quickfix".into()),
                    preferred: true,
                    edits: vec![],
                    data: Some(format!("generate-xml:{}", method.name)),
                });
            }
        }
        if method.params.len() > 1
            && !crate::codegen::statement::param_edits(&doc.text, &java, method).is_empty()
        {
            out.push(CodeAction {
                title: tr!(
                    "MyBatisX: 生成 @Param 注解",
                    "MyBatisX: Generate @Param annotations"
                ),
                kind: Some("quickfix".into()),
                preferred: false,
                edits: vec![],
                data: Some(format!("params:{}", method.name)),
            });
        }
    }
    out
}

/// 仅为可运行的 Mapper XML SELECT 语句提供行号槽动作。
pub fn xml_gutter_actions(doc: &LanguageDocument) -> Vec<GutterAction> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(mapper) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    mapper
        .statements
        .iter()
        .filter(|statement| statement.tag.eq_ignore_ascii_case("select"))
        .filter_map(|statement| {
            let id = statement.attr_value("id")?;
            Some(GutterAction {
                line: lines.range(statement.start, statement.start).start.line,
                icon: Some("run".into()),
                tooltip: tr!("运行 SQL：{id}", "Run SQL: {id}"),
                command: "run-sql-statement".into(),
                argument: Some(id.to_owned()),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
