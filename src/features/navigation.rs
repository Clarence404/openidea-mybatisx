//! 跳转：XML 里的名字指向哪里，哪里用到了它。
use crate::project::java_files::{JavaFile, find_java_from};
use crate::project::mappers::MapperMethods;
use crate::project::properties::resolve_property;
use crate::project::xml_files::{cached_search, find_xmls, same_named_xmls};
use crate::syntax::java::{JavaType, Method};
use crate::syntax::text::ident_span;
use crate::syntax::text::range;
use crate::syntax::xml::{
    MapperXml, RefKind, Reference, column_to_property, param_refs, parse_mapper, tags,
    test_identifiers,
};
use openidea_plugin::Location;
use openidea_plugin::providers::Document;
use std::collections::BTreeSet;

/// 一个 namespace 的 XML 里带这个 id 的标签。
pub fn xml_targets(
    project: &openidea_plugin::Project,
    namespace: &str,
    kind: RefKind,
    id: &str,
) -> Vec<Location> {
    let locations = |files: crate::project::xml_files::XmlFiles| -> Vec<Location> {
        files
            .with_id(kind, id)
            .filter_map(|(file, node)| {
                let id = node.attr("id")?;
                Some(file.location(id.value_start, id.value_end))
            })
            .collect()
    };
    let named = locations(same_named_xmls(project, namespace));
    if !named.is_empty() {
        return named;
    }
    locations(find_xmls(project, namespace))
}

/// 引用这个 id 的地方：同一个 namespace 里直接写 id，别的 Mapper 里带着 namespace。
/// `<sql>` 和 `<resultMap>` 平时由索引直接回答（见 `index.rs`），索引还没建好才问这里，两边要一致。
pub fn usages(
    project: &openidea_plugin::Project,
    doc: &Document,
    xml: &MapperXml,
    namespace: &str,
    kind: RefKind,
    id: &str,
) -> Vec<Location> {
    let in_file = |path: &str, text: &str, xml: &MapperXml| -> Vec<Location> {
        let own = xml.namespace.as_deref().unwrap_or("");
        xml.uses()
            .into_iter()
            .filter(|(r, _)| {
                r.kind == kind && r.id == id && r.namespace.unwrap_or(own) == namespace
            })
            .map(|(_, at)| Location {
                path: path.to_owned(),
                range: range(text, at, at),
            })
            .collect()
    };
    // 没保存的修改以编辑器里的为准。
    let mut out = in_file(&doc.path, &doc.text, xml);
    let mut paths: BTreeSet<String> = find_xmls(project, namespace)
        .files
        .into_iter()
        .map(|file| file.path)
        .collect();
    let full = format!("{namespace}.{id}");
    let hits = cached_search(project, &full, &["*.xml"]).unwrap_or_default();
    let root = project.root().unwrap_or_default();
    paths.extend(
        hits.into_iter()
            .map(|hit| hit.location.path)
            .filter(|path| !crate::project::paths::is_build_output(&root, path)),
    );
    paths.remove(&doc.path);
    for path in paths {
        if let Ok(text) = project.read_file(&path)
            && let Some(xml) = parse_mapper(&text)
            // 同一个 Mapper 的另一份自己也有，用的就是它自己那个。
            && !(xml.namespace.as_deref() == Some(namespace) && xml.defines(kind, id))
        {
            out.extend(in_file(&path, &text, &xml));
        }
    }
    out
}

pub fn reference_targets(
    project: &openidea_plugin::Project,
    doc: &Document,
    xml: &MapperXml,
    reference: &Reference,
) -> Vec<Location> {
    let own = xml.namespace.as_deref().unwrap_or("");
    let namespace = reference.namespace.unwrap_or(own);
    let (kind, id) = (reference.kind, reference.id);
    if namespace == own {
        // 没保存的修改以编辑器里的为准。
        let here: Vec<_> = xml
            .targets(kind)
            .iter()
            .filter_map(|node| node.attr("id").filter(|attr| attr.value == id))
            .map(|attr| Location {
                path: doc.path.clone(),
                range: range(&doc.text, attr.value_start, attr.value_end),
            })
            .collect();
        if !here.is_empty() {
            return here;
        }
    }
    let found = xml_targets(project, namespace, kind, id);
    if !found.is_empty() || kind != RefKind::Statement {
        return found;
    }
    // 被引用的查询也可以写在接口的注解里。
    JavaFile::of_namespace(project, namespace)
        .map(|mapper| MapperMethods::of(project, mapper))
        .and_then(|methods| {
            let (file, method) = methods.find(id)?;
            Some(file.location(method.name_start, method.name_end))
        })
        .into_iter()
        .collect()
}

/// 光标所在的 `<result>` 对应的属性：在 `property` 上，或在 `column` 上。
pub fn result_property(
    project: &openidea_plugin::Project,
    text: &str,
    byte: usize,
    object: &JavaType,
) -> Option<String> {
    if let Some(property) = crate::syntax::xml::property_at(text, byte) {
        return Some(property.to_owned());
    }
    let column = crate::syntax::xml::column_at(text, byte)?;
    let open = text[..byte].rfind('<')?;
    let name = text[open + 1..]
        .split(char::is_whitespace)
        .next()
        .unwrap_or("");
    let (tag, _) = tags(&text[open..], name).next()?;
    // 同一个标签里写了属性名就用它，否则按列名找字段。
    if let Some(property) = crate::syntax::xml::attribute(tag, "property") {
        return Some(property.to_owned());
    }
    let mapped = crate::codegen::method_name::mapping::entity_mapping(project, &object.fqn)
        .and_then(|m| m.columns.into_iter().find(|c| c.column == column));
    Some(mapped.map_or_else(|| column_to_property(column), |c| c.property))
}

/// 普通类里 `userMapper.findById(...)` 形式的方法调用直接跳转到 XML 语句 id。
pub fn typed_call_targets(
    project: &openidea_plugin::Project,
    doc: &Document,
    java: Option<&JavaType>,
    byte: usize,
) -> Option<Vec<Location>> {
    let (word_start, word_end) = ident_span(&doc.text, byte)?;
    let method_name = &doc.text[word_start..word_end];
    let before = doc.text[..word_start].trim_end();
    if !before.ends_with('.') {
        return None;
    }
    let receiver_part = before[..before.len() - 1].trim_end();
    let receiver = receiver_part
        .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
        .find(|part| !part.is_empty())?;
    let declared = declared_type_of(&doc.text, receiver)?;
    // 别的模块里可能有同名的 Mapper，要按这个类的 import 来找。
    let (_, mapper) = find_java_from(project, &declared, java)?;
    mapper
        .is_mapper()
        .then(|| xml_targets(project, &mapper.fqn, RefKind::Statement, method_name))
}

/// 在当前 Java 文本中查找变量声明对应的类型名（字段、参数、局部变量），写了包名时保留。
pub fn declared_type_of(text: &str, var: &str) -> Option<String> {
    let masked = crate::syntax::text::mask_java(text);
    let mut search = 0;
    while let Some(offset) = masked[search..].find(var) {
        let start = search + offset;
        search = start + var.len();
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(crate::syntax::text::is_word_char)
        {
            continue;
        }
        let after = masked[start + var.len()..].chars().next().unwrap_or(' ');
        if crate::syntax::text::is_word_char(after) {
            continue;
        }
        let prefix = masked[..start].trim_end();
        if prefix.is_empty() {
            continue;
        }
        // 只接受「类型 变量」形式，排除 `x var` 之类的普通表达式。
        let end = prefix.len();
        // 去掉泛型（如 List<UserMapper>）后再取类型名。
        if prefix.ends_with('>') {
            continue;
        }
        let type_start = prefix
            .rfind(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$' || ch == '.'))
            .map_or(0, |index| {
                let ch = prefix[index..].chars().next().unwrap_or(' ');
                index + ch.len_utf8()
            });
        let candidate = &prefix[type_start..end];
        let simple = candidate.rsplit('.').next().unwrap_or(candidate);
        if !simple.chars().next().is_some_and(char::is_uppercase) {
            continue;
        }
        return Some(candidate.to_owned());
    }
    None
}

pub fn resolve_xml_property(
    project: &openidea_plugin::Project,
    mapper: &JavaFile,
    method: &Method,
    text: &str,
    byte: usize,
) -> Option<Location> {
    let mut refs = param_refs(text).into_iter();
    if let Some(r) = refs.find(|r| byte >= r.start && byte <= r.end) {
        return resolve_property(project, mapper, method, &r.expr);
    }
    // `test="user.name != null"`：光标停在哪一段就解析到哪一段。
    if let Some((_, "test" | "collection", from)) = attribute_at(text, byte) {
        let (word, end) = ident_span(text, byte)?;
        // `null`、`and` 和数字不是名字。
        test_identifiers(&text[word..end]).first()?;
        let start = crate::syntax::text::after_last(&text[from..byte], |c| {
            !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
        });
        return resolve_property(project, mapper, method, &text[from + start..end]);
    }
    let (name, ..) = test_identifiers(text)
        .into_iter()
        .find(|(_, start, end)| byte >= *start && byte <= *end)?;
    let param = method
        .params
        .iter()
        .find(|p| p.binding() == name || p.name == name)?;
    Some(mapper.location(param.name_start, param.name_end))
}

/// 光标所在的属性：标签名、属性名、值的起点。
pub fn attribute_at(text: &str, byte: usize) -> Option<(&str, &str, usize)> {
    let open = text[..byte].rfind('<')?;
    let head = &text[open + 1..byte];
    let mut quote: Option<(char, usize)> = None;
    for (i, c) in head.char_indices() {
        match quote {
            Some((q, _)) if c == q => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some((c, i)),
            None if c == '>' => return None,
            _ => {}
        }
    }
    let (_, at) = quote?;
    let name = head[..at].trim_end().strip_suffix('=')?.trim_end();
    let name = name.rsplit(char::is_whitespace).next()?;
    let tag = head.split(char::is_whitespace).next()?;
    Some((tag, name, open + 1 + at + 1))
}

/// 光标在 `#{…}` / `${…}` 里时，表达式的起点。
pub fn placeholder_at(text: &str, byte: usize) -> Option<usize> {
    let before = &text[..byte];
    let open = before.rfind("#{").max(before.rfind("${"))? + 2;
    (!before[open..].contains(['}', '\n', '<'])).then_some(open)
}
