//! 静态检查：每条规则怎么判断。面板也用它们。
use crate::codegen::statement_names::statement_names;
use crate::project::java_files::JavaFile;
use crate::project::mappers::{MapperMethods, methods_to_write, missing_statements};
use crate::project::xml_files::{cached_search, find_xmls};
use crate::syntax::java::parse_java;
use crate::syntax::text::Lines;
use crate::syntax::xml::{MapperXml, RefKind, XmlNode, param_refs, parse_mapper, sql_ranges, tags};
use openidea_plugin::providers::Document;
use openidea_plugin::{Diagnostic, Position, Range, Severity, host};
use std::collections::BTreeSet;

/// XML 诊断：namespace 是否能对应到接口、语句是否有同名方法、占位符是否能解析。
pub fn xml_diagnostics(doc: &Document) -> Vec<Diagnostic> {
    let Some(xml) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let Some(project) = host::project_of(&doc.path) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    let mut out = Vec::new();
    let Some(ns) = xml.namespace.as_deref() else {
        out.push(
            Diagnostic::new(
                Range::new(Position::default(), Position::new(0, 7)),
                Severity::Error,
                &tr!(
                    "Mapper XML 缺少 namespace",
                    "The mapper XML has no namespace"
                ),
            )
            .code("mybatisx.namespace"),
        );
        return out;
    };
    let Some(mapper) = JavaFile::of_namespace(&project, ns) else {
        out.push(
            Diagnostic::new(
                lines.range(xml.namespace_start, xml.namespace_end),
                Severity::Warning,
                tr!(
                    "找不到 namespace 对应的 Mapper 接口：{ns}",
                    "No mapper interface for this namespace: {ns}"
                ),
            )
            .code("mybatisx.namespace"),
        );
        return out;
    };
    let methods = MapperMethods::of(&project, mapper);
    for stmt in orphan_statements(&project, &methods, &xml, ns) {
        if let Some(attr) = stmt.attr("id") {
            out.push(
                Diagnostic::new(
                    lines.range(attr.value_start, attr.value_end),
                    Severity::Warning,
                    tr!(
                        "接口 {} 中没有方法 {}",
                        "{} has no method {}",
                        methods.files[0].java.name,
                        attr.value
                    ),
                )
                .code("mybatisx.statement-method"),
            );
        }
    }
    for stmt in &xml.statements {
        let Some(id) = stmt.attr_value("id") else {
            out.push(
                Diagnostic::new(
                    lines.range(stmt.start, stmt.name_end),
                    Severity::Error,
                    tr!("<{}> 缺少 id", "<{}> has no id", stmt.tag),
                )
                .code("mybatisx.statement-id"),
            );
            continue;
        };
        let Some((file, method)) = methods.find(id) else {
            continue;
        };
        let body = &doc.text[stmt.start..stmt.end];
        // `param1`、`_parameter`、`list` 等是 MyBatis 总会给的名字。
        let builtin = |name: &str| {
            matches!(
                name,
                "_parameter" | "_databaseId" | "list" | "collection" | "array" | "ew"
            ) || ["param", "arg"].iter().any(|p| {
                name.strip_prefix(p)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        };
        let known: BTreeSet<String> = method
            .params
            .iter()
            .map(|p| p.binding().to_owned())
            .chain(crate::syntax::xml::local_vars(body))
            .collect();
        // 唯一的参数没写 @Param 时：对象直接引用属性，简单类型用什么名字都行。
        let any_name =
            method.only_param().is_some() || method.params.iter().any(|p| p.has_unknown_binding());
        for r in param_refs(body) {
            // `ids[0]` 是 ids 的一个元素。
            let head = r.expr.split(['.', '[']).next().unwrap_or("").trim();
            // `${@cn.hutool.StrUtil@f(x)}` 是静态方法调用，不是参数。
            if any_name
                || head.is_empty()
                || r.expr.starts_with('@')
                || builtin(head)
                || known.contains(head)
            {
                continue;
            }
            out.push(
                Diagnostic::new(
                    lines.range(stmt.start + r.expr_start, stmt.start + r.expr_end),
                    Severity::Warning,
                    tr!(
                        "无法解析参数 {head}；可用参数：{}",
                        "Unknown parameter {head}. Available: {}",
                        known.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .code("mybatisx.param"),
            );
        }
        for r in param_refs(body).iter().filter(|r| is_raw_text(r)) {
            out.push(
                Diagnostic::new(
                    lines.range(stmt.start + r.start, stmt.start + r.end),
                    Severity::Info,
                    tr!(
                        "${{{}}} 是文本直拼，存在 SQL 注入风险；建议改用 #{{}} 参数占位符",
                        "${{{}}} pastes text into the SQL and allows SQL injection. Use #{{}} instead",
                        r.expr
                    ),
                )
                .code("mybatisx.raw-interpolation"),
            );
        }
        if writes_whole_table(&doc.text, &xml, stmt) {
            out.push(
                Diagnostic::new(
                    lines.range(stmt.name_start, stmt.name_end),
                    Severity::Warning,
                    tr!(
                        "<{}> 没有 WHERE 条件，会作用到整张表",
                        "<{}> has no WHERE and affects the whole table",
                        stmt.tag
                    ),
                )
                .code("mybatisx.missing-where"),
            );
        }
        let comparisons = empty_string_comparisons(stmt);
        if comparisons.is_empty() {
            continue;
        }
        // 要读参数类型的源文件，有这种比较时才读。
        let names = statement_names(&project, Some(&file.java), method, body);
        for (name, start, end) in comparisons {
            if !names.iter().any(|(n, ty)| *n == name && is_numeric(ty)) {
                continue;
            }
            let compared = &doc.text[start..end];
            out.push(
                Diagnostic::new(
                    lines.range(start, end),
                    Severity::Warning,
                    tr!(
                        "{name} 是数值类型，`{compared}` 会把 0 当成空值；建议只和 null 比较",
                        "{name} is a number and `{compared}` treats 0 as empty. Compare with null only"
                    ),
                )
                .code("mybatisx.numeric-empty-string"),
            );
        }
    }
    out
}

/// 接口里没有对应方法、也没有别的地方用到的语句。
pub fn orphan_statements<'a>(
    project: &openidea_plugin::Project,
    methods: &MapperMethods,
    xml: &'a MapperXml,
    namespace: &str,
) -> Vec<&'a XmlNode> {
    fn calls(xml: &MapperXml, namespace: &str, id: &str) -> bool {
        xml.references().iter().any(|r| {
            r.kind == RefKind::Statement
                && r.id == id
                && r.namespace.is_none_or(|ns| ns == namespace)
        })
    }
    let mut out: Vec<_> = xml
        .statements
        .iter()
        .filter(|stmt| {
            let Some(id) = stmt.attr_value("id") else {
                return false;
            };
            // PageHelper 用 `查询id_COUNT` 代替自动生成的 count 语句。
            let counts = id
                .strip_suffix("_COUNT")
                .is_some_and(|query| !methods.lacks(query) || xml.statement(query).is_some());
            methods.lacks(id) && !counts && !calls(xml, namespace, id)
        })
        .collect();
    if out.is_empty() {
        return out;
    }
    // 其他文件也可能用到：同 namespace 的 XML、别的 Mapper，或 `sqlSession.selectList("a.M.x")`。
    let others = find_xmls(project, namespace);
    let Ok(uses) = cached_search(project, &format!("{namespace}."), &["*.xml", "*.java"]) else {
        return Vec::new();
    };
    out.retain(|stmt| {
        let id = stmt.attr_value("id").unwrap_or("");
        let full = format!("{namespace}.{id}");
        let used = uses.iter().any(|hit| {
            hit.line.match_indices(&full).any(|(at, _)| {
                let next = hit.line[at + full.len()..].chars().next();
                !next.is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        });
        !used && !others.files.iter().any(|f| calls(&f.xml, namespace, id))
    });
    out
}

/// `${}` 把文本拼进 SQL。
///
/// MyBatis-Plus 条件构造器生成的片段里用的是 `#{}`，不算；`${@类@常量}`、`${@类@方法()}`
/// 的内容由代码决定，也换不成 `#{}`。
pub fn is_raw_text(r: &crate::syntax::xml::ParamRef) -> bool {
    let last = r.expr.rsplit('.').next().unwrap_or("");
    // `getCustomSqlSegment()` 和 `customSqlSegment` 是同一个属性。
    let name = last.trim_end_matches("()");
    let name = name.strip_prefix("get").unwrap_or(name);
    let generated = [
        "customSqlSegment",
        "sqlSegment",
        "sqlSet",
        "sqlSelect",
        "sqlFirst",
        "sqlComment",
    ];
    r.kind == '$'
        && !r.expr.trim_start().starts_with('@')
        && !generated.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// 没有 WHERE 的 UPDATE / DELETE。看不出来时（引用了别处的片段、拼了一段文本）不算。
pub fn writes_whole_table(text: &str, xml: &MapperXml, stmt: &XmlNode) -> bool {
    if !matches!(stmt.tag.as_str(), "update" | "delete") {
        return false;
    }
    let body = crate::syntax::xml::body_without_comments(text, stmt);
    // `<update>` 里也常写 TRUNCATE、DDL 和存储过程。
    let first = sql_ranges(&body)
        .first()
        .and_then(|&(start, end)| body[start..end].split_whitespace().next())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(first.as_str(), "update" | "delete") && !may_filter(text, xml, &body, 0)
}

pub fn may_filter(text: &str, xml: &MapperXml, body: &str, depth: usize) -> bool {
    if body.to_ascii_lowercase().contains("where") || depth > 8 {
        return true;
    }
    let pasted = param_refs(body).iter().any(|r| {
        // 表名、字段名和值的位置上不会是条件。
        let before = body[..r.start].trim_end().to_ascii_lowercase();
        let word = before.rsplit(char::is_whitespace).next().unwrap_or("");
        r.kind == '$'
            && !before.ends_with(['=', ',', '.', '(', '\'', '"', '`'])
            && !matches!(word, "update" | "from" | "set")
    });
    pasted
        || tags(body, "include").any(|(tag, _)| {
            let id = crate::syntax::xml::attribute(tag, "refid").unwrap_or("");
            let mut fragments = xml.fragments.iter();
            fragments
                .find(|f| f.attr_value("id") == Some(id))
                .is_none_or(|f| {
                    let body = crate::syntax::xml::body_without_comments(text, f);
                    may_filter(text, xml, &body, depth + 1)
                })
        })
}

/// `test` 里和空字符串的比较：名字、比较表达式的位置。
pub fn empty_string_comparisons(stmt: &XmlNode) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    for node in &stmt.children {
        if let ("if" | "when", Some(attr)) = (node.tag.as_str(), node.attr("test")) {
            let test = attr.value.as_str();
            for (at, _) in test.match_indices("!=") {
                let right = test[at + 2..].trim_start();
                if !right.starts_with("''") && !right.starts_with("\"\"") {
                    continue;
                }
                let left = test[..at].trim_end();
                let start = crate::syntax::text::after_last(left, |c| {
                    !(c.is_alphanumeric() || matches!(c, '_' | '.'))
                });
                let end = test.len() - right.len() + 2;
                if start < left.len() {
                    let name = left[start..].to_owned();
                    out.push((name, attr.value_start + start, attr.value_start + end));
                }
            }
        }
        out.extend(empty_string_comparisons(node));
    }
    out
}

pub fn is_numeric(ty: &str) -> bool {
    matches!(
        ty.trim().rsplit('.').next().unwrap_or(ty),
        "Integer"
            | "int"
            | "Long"
            | "long"
            | "Short"
            | "short"
            | "Byte"
            | "byte"
            | "Double"
            | "double"
            | "Float"
            | "float"
            | "BigDecimal"
            | "BigInteger"
    )
}

/// Java 诊断：Mapper 抽象方法是否已有 XML 或注解语句。
pub fn java_diagnostics(doc: &Document) -> Vec<Diagnostic> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    let mut wrapper_out = Vec::new();
    for (start, label) in crate::sql::wrapper::source::null_condition_calls(&doc.text) {
        let method_len = label.split('(').next().map_or(0, str::len);
        wrapper_out.push(
            Diagnostic::new(
                lines.range(start, start + method_len),
                Severity::Warning,
                tr!(
                    "条件恒假/恒真：{label} 使用 null 比较，应改用 isNull/isNotNull",
                    "{label} compares with null, which is never true. Use isNull or isNotNull"
                ),
            )
            .code("mybatisx.wrapper-null"),
        );
    }
    if !java.is_mapper() {
        return wrapper_out;
    }
    let Some(project) = host::project_of(&doc.path) else {
        return wrapper_out;
    };
    let mut out = wrapper_out;
    let expected = methods_to_write(&project, &java);
    let ids = expected.iter().map(|m| m.name.as_str());
    let missing = missing_statements(&project, &java.fqn, ids);
    for method in expected {
        if missing.contains(&method.name.as_str()) {
            out.push(
                Diagnostic::new(
                    lines.range(method.name_start, method.name_end),
                    Severity::Warning,
                    tr!(
                        "方法 {} 没有对应的 XML 语句或 SQL 注解",
                        "The method {} has no XML statement or SQL annotation",
                        method.name
                    ),
                )
                .code("mybatisx.missing-statement"),
            );
        }
    }
    out
}

#[cfg(test)]
#[path = "inspections_tests.rs"]
mod tests;
