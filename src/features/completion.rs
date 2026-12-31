//! 补全。
use crate::codegen::statement_names::statement_names;
use crate::features::navigation::{attribute_at, placeholder_at};
use crate::project::java_files::{JavaFile, find_java_by_namespace};
use crate::project::mappers::{MapperMethods, methods_to_write};
use crate::project::properties::object_at;
use crate::syntax::java::parse_java;
use crate::syntax::text::{Lines, after_last, byte_at};
use crate::syntax::xml::{object_scopes, tags};
use openidea_plugin::providers::{CompletionItem, CompletionKind, Document};
use openidea_plugin::{Position, host};

pub fn xml_completion(doc: &Document, byte: usize) -> Vec<CompletionItem> {
    let text = &doc.text;
    let lines = Lines::new(text);
    let item = |label: &str, kind: CompletionKind, detail: &str, from: usize| {
        let mut item = CompletionItem::new(label, kind);
        item.detail = (!detail.is_empty()).then(|| detail.to_owned());
        item.replace = Some(lines.range(from, byte));
        // 排在编辑器自带的模板前面。
        item.sort_text = Some(format!("0{label}"));
        item
    };
    let Some(project) = host::project_of(&doc.path) else {
        return Vec::new();
    };
    // 没写完的 XML 也要能提示，所以按最近的开始标签定位，不要求整个文件能解析。
    let namespace = crate::syntax::xml::tags(text, "mapper")
        .next()
        .and_then(|(tag, _)| crate::syntax::xml::attribute(tag, "namespace"));
    let Some(namespace) = namespace else {
        return Vec::new();
    };
    let java =
        || find_java_by_namespace(&project, namespace).and_then(|(_, text)| parse_java(&text));
    let names = || -> Option<Vec<(String, String)>> {
        const STATEMENTS: &[&str] = &["select", "insert", "update", "delete"];
        let start = crate::syntax::xml::last_open_tag(text, byte, STATEMENTS)?;
        // 四个标签名一样长。
        let (tag, _) = tags(&text[start..], &text[start + 1..start + 7]).next()?;
        let id = crate::syntax::xml::attribute(tag, "id")?;
        let methods = MapperMethods::of(&project, JavaFile::of_namespace(&project, namespace)?);
        let (file, method) = methods.find(id)?;
        let body = &text[start..byte];
        Some(statement_names(&project, Some(&file.java), method, body))
    };
    let names = || names().unwrap_or_default();
    if let Some(open) = placeholder_at(text, byte) {
        return names()
            .into_iter()
            .map(|(name, ty)| item(&name, CompletionKind::Variable, &ty, open))
            .collect();
    }
    let Some((tag, attribute, from)) = attribute_at(text, byte) else {
        return Vec::new();
    };
    let ids = |tag: &str| -> Vec<CompletionItem> {
        crate::syntax::xml::tags(text, tag)
            .filter_map(|(t, _)| crate::syntax::xml::attribute(t, "id"))
            .map(|id| item(id, CompletionKind::Variable, "", from))
            .collect()
    };
    match (tag, attribute) {
        (_, "resultType" | "parameterType" | "type" | "ofType" | "javaType" | "namespace") => {
            let name = from + after_last(&text[from..byte], |c| c == '.');
            let (package, typed) = (&text[from..name], &text[name..byte]);
            let mapper = attribute == "namespace";
            crate::project::java_files::classes_like(&project, &doc.path, package, typed, mapper)
                .into_iter()
                .enumerate()
                .map(|(i, class)| {
                    let mut item = item(&class.name, CompletionKind::Class, &class.fqn, from);
                    item.insert_text = class.fqn;
                    item.filter_text = Some(text[from..byte].to_owned());
                    item.sort_text = Some(format!("0{i:04}"));
                    item
                })
                .collect()
        }
        (_, "resultMap" | "extends") => ids("resultMap"),
        ("include", "refid") => ids("sql"),
        ("select" | "insert" | "update" | "delete", "id") => java()
            .map(|java| {
                methods_to_write(&project, &java)
                    .into_iter()
                    .filter(|m| !text.contains(&format!("id=\"{}\"", m.name)))
                    .map(|m| item(&m.name, CompletionKind::Method, &m.return_type, from))
                    .collect()
            })
            .unwrap_or_default(),
        ("if" | "when", "test") => {
            let from = text[from..byte]
                .rfind(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                .map_or(from, |i| from + i + 1);
            names()
                .into_iter()
                .map(|(name, ty)| item(&name, CompletionKind::Variable, &ty, from))
                .collect()
        }
        ("foreach", "collection") => names()
            .into_iter()
            .filter(|(_, ty)| ty.contains('<') || ty.ends_with("[]"))
            .map(|(name, ty)| item(&name, CompletionKind::Variable, &ty, from))
            .collect(),
        ("id" | "result" | "association" | "collection", "property" | "column") => {
            let mapper = java();
            let entity = object_at(&project, &object_scopes(text, byte), mapper.as_ref()).and_then(
                |object| {
                    crate::codegen::method_name::mapping::entity_mapping(&project, &object.java.fqn)
                },
            );
            entity
                .map(|m| m.columns)
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    let label = if attribute == "property" {
                        &c.property
                    } else {
                        &c.column
                    };
                    item(label, CompletionKind::Field, &c.ty, from)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// OI 把语句里的 SQL 当作嵌入语言，只问 SQL 的补全；这里回到完整的 XML 上回答。
pub fn embedded_completion(doc: &Document, at: Position) -> Option<Vec<CompletionItem>> {
    if !doc.path.ends_with(".xml") {
        return None;
    }
    let text = host::project_of(&doc.path)?.read_file(&doc.path).ok()?;
    let byte = byte_at(&text, at)?;
    placeholder_at(&text, byte)?;
    let xml = Document {
        language: "xml".into(),
        text,
        ..doc.clone()
    };
    Some(xml_completion(&xml, byte))
}

pub fn java_completion(doc: &Document, byte: usize) -> Vec<CompletionItem> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    if !java.is_mapper() {
        return Vec::new();
    }
    let (line_start, _) = crate::syntax::text::line_bounds(&doc.text, byte);
    if doc.text[line_start..byte].trim_start().starts_with('@') {
        return [
            "@Select", "@Insert", "@Update", "@Delete", "@Param", "@Mapper", "@Results",
        ]
        .iter()
        .map(|ann| CompletionItem::new(ann, CompletionKind::Keyword))
        .collect();
    }
    crate::codegen::method_name::insert::completion(doc, &java, byte)
}

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;
