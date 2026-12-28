//! 编辑器功能：定义跳转、补全、诊断、代码操作与行标记。
use std::collections::BTreeSet;

use openidea_plugin::language_features::{Document as LanguageDocument, GutterAction};
use openidea_plugin::providers::{
    CodeAction, CompletionItem, CompletionKind, CompletionList, Document, Providers,
};
use openidea_plugin::{
    Diagnostic, Error, Location, NotificationLevel, Position, Range, Severity, TextEdit, host,
};

use crate::java::{JavaType, Method, parse_java};
use crate::project::{
    JavaFile, MapperMethods, base_type, cached_search, find_java_by_namespace, find_java_from,
    find_property, find_xml, find_xmls, is_scalar, missing_statements, object_at, resolve_property,
    same_named_xmls, type_name,
};
use crate::text::{Lines, byte_at, range, word_span};
use crate::xml::{
    MapperXml, RefKind, Reference, XmlNode, column_to_property, object_scopes, param_refs,
    parse_mapper, sql_ranges, tags, test_identifiers,
};

#[derive(Default)]
pub struct FeatureProvider;

impl Providers for FeatureProvider {
    fn definition(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        let Some(byte) = byte_at(&doc.text, at) else {
            return Vec::new();
        };
        if doc.language == "xml" {
            self.xml_definition(doc, byte)
        } else if doc.language == "java" {
            self.java_definition(doc, byte)
        } else {
            Vec::new()
        }
    }

    fn completion(
        &mut self,
        doc: &Document,
        at: Position,
        _trigger: Option<&str>,
    ) -> Vec<CompletionItem> {
        let Some(byte) = byte_at(&doc.text, at) else {
            return Vec::new();
        };
        match doc.language.as_str() {
            "xml" => xml_completion(doc, byte),
            "java" => java_completion(doc, byte),
            "sql" => embedded_completion(doc, at).unwrap_or_else(sql_completion),
            _ => Vec::new(),
        }
    }

    /// 方法名提示依赖已经写了什么，Java 里每输入一段都重新问。
    fn completion_list(
        &mut self,
        doc: &Document,
        at: Position,
        trigger: Option<&str>,
    ) -> CompletionList {
        CompletionList {
            items: self.completion(doc, at, trigger),
            incomplete: matches!(doc.language.as_str(), "java" | "xml"),
        }
    }

    fn code_actions(&mut self, doc: &Document, selection: Range) -> Vec<CodeAction> {
        if doc.language == "java" {
            java_code_actions(doc, selection)
        } else {
            Vec::new()
        }
    }

    /// 快速修复被选中后才计算编辑：生成 SQL 与生成 @Param 都需要当前文件内容。
    fn resolve_code_action(
        &mut self,
        doc: &Document,
        action: CodeAction,
    ) -> Result<CodeAction, Error> {
        let Some(data) = action.data.clone() else {
            return Ok(action);
        };
        let Some(java) = parse_java(&doc.text) else {
            return Ok(action);
        };
        if let Some(name) = data.strip_prefix("smart-sql:") {
            let project = host::project_of(&doc.path).ok_or_else(|| {
                Error::Invalid(tr!("文件不在项目里", "The file is not in the project"))
            })?;
            let edits =
                crate::smartjpa::edits(&project, &doc.path, &doc.text, name).inspect_err(|e| {
                    host::notify(NotificationLevel::Warning, "MyBatisX", &e.to_string());
                })?;
            return Ok(CodeAction { edits, ..action });
        }
        if let Some(method_name) = data.strip_prefix("generate-sql:") {
            let Some(method) = java.methods.iter().find(|m| m.name == method_name) else {
                return Ok(action);
            };
            let Some(ann) = method.sql_annotation().map(|(_, a)| a) else {
                return Ok(action);
            };
            let sql = host::project_of(&doc.path)
                .and_then(|project| crate::smartjpa::mapping_for(&project, &java, None))
                .and_then(|mapping| {
                    crate::smartjpa::annotation_sql_for(&doc.text, method, &mapping)
                });
            let Some(sql) = sql else {
                host::notify(
                    NotificationLevel::Warning,
                    "MyBatisX",
                    &tr!(
                        "无法从方法名 {} 推导 SQL",
                        "No SQL can be derived from the method name {}",
                        method.name
                    ),
                );
                return Ok(action);
            };
            // 注解参数整体替换，避免在括号内再拼字符串。
            let (start, end) = (ann.start, ann.end);
            let text = doc.text[start..end].to_owned();
            let name = text
                .split_once('(')
                .map(|(head, _)| head.to_owned())
                .unwrap_or(text);
            let new_text = format!("{name}(\"{}\")", sql.replace('"', "\\\""));
            let mut resolved = action;
            resolved.edits = vec![(
                doc.path.clone(),
                vec![TextEdit {
                    range: range(&doc.text, start, end),
                    text: new_text,
                }],
            )];
            return Ok(resolved);
        }
        if let Some(method_name) = data.strip_prefix("params:") {
            let Some(method) = java.methods.iter().find(|m| m.name == method_name) else {
                return Ok(action);
            };
            let edits = crate::codegen::param_edits(&doc.text, &java, method);
            if edits.is_empty() {
                return Ok(action);
            }
            let mut resolved = action;
            resolved.edits = vec![(doc.path.clone(), edits)];
            return Ok(resolved);
        }
        if let Some(method_name) = data.strip_prefix("generate-xml:") {
            let Some(method) = java.methods.iter().find(|m| m.name == method_name) else {
                return Ok(action);
            };
            let Some(project) = host::project_of(&doc.path) else {
                return Ok(action);
            };
            let (path, edits) =
                crate::codegen::generate_statement_edits(&project, &doc.path, &java, method)?;
            if edits.is_empty() {
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisX",
                    &tr!(
                        "已创建 {path}，其中包含语句 {}",
                        "Created {path} with the statement {}",
                        method.name
                    ),
                );
                return Ok(action);
            }
            return Ok(CodeAction {
                edits: vec![(path, edits)],
                ..action
            });
        }
        Ok(action)
    }
}

impl FeatureProvider {
    fn xml_definition(&mut self, doc: &Document, byte: usize) -> Vec<Location> {
        if let Some(class_name) = crate::xml::class_name_at(&doc.text, byte) {
            return host::project_of(&doc.path)
                .map(|project| crate::project::class_locations(&project, class_name, &doc.path))
                .unwrap_or_default();
        }
        let Some(xml) = parse_mapper(&doc.text) else {
            return Vec::new();
        };
        let Some(project) = host::project_of(&doc.path) else {
            return Vec::new();
        };
        let Some(namespace) = xml.namespace.as_deref() else {
            return Vec::new();
        };
        // `refid`、`resultMap`、`extends`、`select` 跳到被引用的标签。
        let mut references = xml.references().into_iter();
        if let Some(reference) = references.find(|r| (r.start..=r.end).contains(&byte)) {
            return reference_targets(&project, doc, &xml, &reference);
        }
        // 反过来，在 `<sql id>`、`<resultMap id>` 上跳到用到它的地方。
        for kind in [RefKind::Fragment, RefKind::ResultMap] {
            let mut ids = xml.targets(kind).iter().filter_map(|node| node.attr("id"));
            if let Some(id) = ids.find(|id| (id.value_start..=id.value_end).contains(&byte)) {
                return usages(&project, doc, &xml, namespace, kind, &id.value);
            }
        }
        let mapper = JavaFile::of_namespace(&project, namespace);
        // resultMap 里的列名、属性名跳到那一层对象的字段或 getter。
        let scopes = object_scopes(&doc.text, byte);
        if let Some(object) = object_at(&project, &scopes, mapper.as_ref().map(|m| &m.java))
            && let Some(property) = result_property(&project, &doc.text, byte, &object.java)
            && let Some(found) = find_property(&project, object, &property)
        {
            return vec![found.owner.location(found.start, found.end)];
        }
        let Some(mapper) = mapper else {
            return Vec::new();
        };
        if byte >= xml.namespace_start && byte <= xml.namespace_end {
            return vec![mapper.location(mapper.java.name_start, mapper.java.name_end)];
        }
        let statement = xml
            .statements
            .iter()
            .find(|s| byte >= s.start && byte <= s.end);
        let Some(id) = statement.and_then(|s| s.attr("id")) else {
            return Vec::new();
        };
        let methods = MapperMethods::of(&project, mapper);
        let on_id = byte >= id.value_start && byte <= id.value_end;
        let Some((file, method)) = methods.find(&id.value) else {
            // 只给嵌套 `select="…"` 用的语句没有对应的方法。
            return if on_id {
                usages(
                    &project,
                    doc,
                    &xml,
                    namespace,
                    RefKind::Statement,
                    &id.value,
                )
            } else {
                Vec::new()
            };
        };
        if on_id {
            return vec![file.location(method.name_start, method.name_end)];
        }
        resolve_xml_property(&project, file, method, &doc.text, byte)
            .into_iter()
            .collect()
    }

    fn java_definition(&mut self, doc: &Document, byte: usize) -> Vec<Location> {
        let Some(project) = host::project_of(&doc.path) else {
            return Vec::new();
        };
        let java = parse_java(&doc.text);
        let targets = typed_call_targets(&project, doc, java.as_ref(), byte).unwrap_or_default();
        if !targets.is_empty() {
            return targets;
        }
        let Some(java) = java.filter(JavaType::is_mapper) else {
            return Vec::new();
        };
        let Some((word_start, word_end)) = word_span(&doc.text, byte) else {
            return Vec::new();
        };
        let word = &doc.text[word_start..word_end];
        if java.methods.iter().any(|m| m.name == word) {
            return xml_targets(&project, &java.fqn, RefKind::Statement, word);
        }
        Vec::new()
    }
}

/// 一个 namespace 的 XML 里带这个 id 的标签。
fn xml_targets(
    project: &openidea_plugin::Project,
    namespace: &str,
    kind: RefKind,
    id: &str,
) -> Vec<Location> {
    let locations = |files: crate::project::XmlFiles| -> Vec<Location> {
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
fn usages(
    project: &openidea_plugin::Project,
    doc: &Document,
    xml: &MapperXml,
    namespace: &str,
    kind: RefKind,
    id: &str,
) -> Vec<Location> {
    let in_file = |path: &str, text: &str, xml: &MapperXml| -> Vec<Location> {
        let own = xml.namespace.as_deref().unwrap_or("");
        xml.references()
            .iter()
            .filter(|r| r.kind == kind && r.id == id && r.namespace.unwrap_or(own) == namespace)
            .map(|r| Location {
                path: path.to_owned(),
                range: range(text, r.id_start, r.end),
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
            .filter(|path| !crate::project::is_build_output(&root, path)),
    );
    paths.remove(&doc.path);
    for path in paths {
        if let Ok(text) = project.read_file(&path)
            && let Some(xml) = parse_mapper(&text)
        {
            out.extend(in_file(&path, &text, &xml));
        }
    }
    out
}

fn reference_targets(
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
fn result_property(
    project: &openidea_plugin::Project,
    text: &str,
    byte: usize,
    object: &JavaType,
) -> Option<String> {
    if let Some(property) = crate::xml::property_at(text, byte) {
        return Some(property.to_owned());
    }
    let column = crate::xml::column_at(text, byte)?;
    let open = text[..byte].rfind('<')?;
    let name = text[open + 1..]
        .split(char::is_whitespace)
        .next()
        .unwrap_or("");
    let (tag, _) = tags(&text[open..], name).next()?;
    // 同一个标签里写了属性名就用它，否则按列名找字段。
    if let Some(property) = crate::xml::attribute(tag, "property") {
        return Some(property.to_owned());
    }
    let mapped = crate::smartjpa::entity_mapping(project, &object.fqn)
        .and_then(|m| m.columns.into_iter().find(|c| c.column == column));
    Some(mapped.map_or_else(|| column_to_property(column), |c| c.property))
}

/// 普通类里 `userMapper.findById(...)` 形式的方法调用直接跳转到 XML 语句 id。
fn typed_call_targets(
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

/// 取光标所在的 Java 标识符区间（`text::word_span` 会把 `.` 当作单词字符，不适用于成员调用）。
pub(crate) fn ident_span(text: &str, byte: usize) -> Option<(usize, usize)> {
    if byte > text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let ident = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    let mut start = byte;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if ident(ch) {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    let mut end = byte;
    while end < text.len() {
        let ch = text[end..].chars().next()?;
        if ident(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then_some((start, end))
}

/// 在当前 Java 文本中查找变量声明对应的类型名（字段、参数、局部变量），写了包名时保留。
fn declared_type_of(text: &str, var: &str) -> Option<String> {
    let masked = crate::text::mask_java(text);
    let mut search = 0;
    while let Some(offset) = masked[search..].find(var) {
        let start = search + offset;
        search = start + var.len();
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(crate::text::is_word_char)
        {
            continue;
        }
        let after = masked[start + var.len()..].chars().next().unwrap_or(' ');
        if crate::text::is_word_char(after) {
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

pub(crate) fn find_xml_text(
    project: &openidea_plugin::Project,
    java: &JavaType,
) -> Option<(String, String)> {
    let (path, _) = find_xml(project, java);
    let path = path?;
    let text = project.read_file(&path).ok()?;
    Some((path, text))
}

fn resolve_xml_property(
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
        let start = crate::text::after_last(&text[from..byte], |c| {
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
fn attribute_at(text: &str, byte: usize) -> Option<(&str, &str, usize)> {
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
fn placeholder_at(text: &str, byte: usize) -> Option<usize> {
    let before = &text[..byte];
    let open = before.rfind("#{").max(before.rfind("${"))? + 2;
    (!before[open..].contains(['}', '\n', '<'])).then_some(open)
}

/// 语句里可以引用的名字与类型：参数（及其属性）、foreach 与 bind 的局部变量。
/// `mapper` 是声明 `method` 的接口：参数类型同名时按它的 import 区分。
pub(crate) fn statement_names(
    project: &openidea_plugin::Project,
    mapper: Option<&JavaType>,
    method: &Method,
    body: &str,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let fields = |ty: &str| -> Vec<(String, String)> {
        let base = base_type(ty);
        if is_scalar(base) || matches!(base, "Object" | "Map" | "List" | "Collection" | "Set") {
            return Vec::new();
        }
        find_java_from(project, type_name(ty), mapper)
            .and_then(|(_, java)| crate::smartjpa::entity_mapping(project, &java.fqn))
            .map(|m| m.columns.into_iter().map(|c| (c.property, c.ty)).collect())
            .unwrap_or_default()
    };
    let element = |ty: &str| {
        ty.split_once('<')
            .map(|(_, inner)| inner.trim_end_matches('>').trim().to_owned())
            .or_else(|| ty.strip_suffix("[]").map(str::to_owned))
    };
    let only = method.only_param();
    for param in method.params.iter().filter(|p| !p.is_special()) {
        let own = fields(&param.ty);
        if only.is_some() && !own.is_empty() {
            out.extend(own);
            continue;
        }
        out.push((param.binding().to_owned(), param.ty.clone()));
        out.extend(
            own.into_iter()
                .map(|(name, ty)| (format!("{}.{name}", param.binding()), ty)),
        );
    }
    for (tag, _) in tags(body, "foreach") {
        let collection = crate::xml::attribute(tag, "collection").unwrap_or("");
        let named = out.iter().find(|(name, _)| name == collection);
        let ty = named
            .and_then(|(_, ty)| element(ty))
            .or_else(|| only.and_then(|p| element(&p.ty)))
            .unwrap_or_default();
        if let Some(item) = crate::xml::attribute(tag, "item") {
            out.push((item.to_owned(), ty.clone()));
            out.extend(
                fields(&ty)
                    .into_iter()
                    .map(|(name, ty)| (format!("{item}.{name}"), ty)),
            );
        }
    }
    for name in crate::xml::local_vars(body) {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, String::new()));
        }
    }
    out
}

fn xml_completion(doc: &Document, byte: usize) -> Vec<CompletionItem> {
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
    let namespace = crate::xml::tags(text, "mapper")
        .next()
        .and_then(|(tag, _)| crate::xml::attribute(tag, "namespace"));
    let Some(namespace) = namespace else {
        return Vec::new();
    };
    let java =
        || find_java_by_namespace(&project, namespace).and_then(|(_, text)| parse_java(&text));
    let names = || -> Option<Vec<(String, String)>> {
        const STATEMENTS: &[&str] = &["select", "insert", "update", "delete"];
        let start = crate::xml::last_open_tag(text, byte, STATEMENTS)?;
        // 四个标签名一样长。
        let (tag, _) = tags(&text[start..], &text[start + 1..start + 7]).next()?;
        let id = crate::xml::attribute(tag, "id")?;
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
        crate::xml::tags(text, tag)
            .filter_map(|(t, _)| crate::xml::attribute(t, "id"))
            .map(|id| item(id, CompletionKind::Variable, "", from))
            .collect()
    };
    match (tag, attribute) {
        (_, "resultType" | "parameterType" | "type" | "ofType" | "javaType" | "namespace") => {
            let typed = text[from..byte]
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_lowercase();
            crate::project::project_class_names(&project)
                .into_iter()
                .filter(|(name, _)| name.to_lowercase().contains(&typed))
                .take(200)
                .map(|(name, fqn)| {
                    let mut item = item(&name, CompletionKind::Class, &fqn, from);
                    item.insert_text = fqn;
                    item.filter_text = Some(text[from..byte].to_owned());
                    item
                })
                .collect()
        }
        (_, "resultMap" | "extends") => ids("resultMap"),
        ("include", "refid") => ids("sql"),
        ("select" | "insert" | "update" | "delete", "id") => java()
            .map(|java| {
                java.methods
                    .iter()
                    .filter(|m| m.is_abstract() && !m.has_annotation_sql())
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
            let entity = object_at(&project, &object_scopes(text, byte), mapper.as_ref())
                .and_then(|object| crate::smartjpa::entity_mapping(&project, &object.java.fqn));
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
fn embedded_completion(doc: &Document, at: Position) -> Option<Vec<CompletionItem>> {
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

fn sql_completion() -> Vec<CompletionItem> {
    [
        "SELECT",
        "FROM",
        "WHERE",
        "INSERT INTO",
        "UPDATE",
        "DELETE FROM",
        "JOIN",
        "LEFT JOIN",
        "GROUP BY",
        "ORDER BY",
        "LIMIT",
        "VALUES",
        "SET",
        "AND",
        "OR",
    ]
    .iter()
    .map(|k| CompletionItem::new(k, CompletionKind::Keyword))
    .collect()
}

fn java_completion(doc: &Document, byte: usize) -> Vec<CompletionItem> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    if !java.is_mapper() {
        return Vec::new();
    }
    let (line_start, _) = crate::text::line_bounds(&doc.text, byte);
    if doc.text[line_start..byte].trim_start().starts_with('@') {
        return [
            "@Select", "@Insert", "@Update", "@Delete", "@Param", "@Mapper", "@Results",
        ]
        .iter()
        .map(|ann| CompletionItem::new(ann, CompletionKind::Keyword))
        .collect();
    }
    crate::smartjpa::completion(doc, &java, byte)
}

fn java_code_actions(doc: &Document, selection: Range) -> Vec<CodeAction> {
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
    if let Some(crate::smartjpa::Target::Bare(start, end)) =
        crate::smartjpa::target(&doc.text, &java, byte)
    {
        let name = &doc.text[start..end];
        if crate::smartjpa::looks_generable(name) {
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
        if method.is_abstract()
            && !method.has_annotation_sql()
            && let Some(project) = host::project_of(&doc.path)
        {
            let ids = std::iter::once(method.name.as_str());
            if !missing_statements(&project, &java.fqn, ids).is_empty() {
                if crate::smartjpa::looks_generable(&method.name) {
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
            && !crate::codegen::param_edits(&doc.text, &java, method).is_empty()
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
            .chain(crate::xml::local_vars(body))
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
pub(crate) fn orphan_statements<'a>(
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

/// `${}` 把文本拼进 SQL。MyBatis-Plus 条件构造器生成的片段里用的是 `#{}`，不算。
pub(crate) fn is_raw_text(r: &crate::xml::ParamRef) -> bool {
    r.kind == '$'
        && !matches!(
            r.expr.rsplit('.').next(),
            Some(
                "customSqlSegment"
                    | "sqlSegment"
                    | "sqlSet"
                    | "sqlSelect"
                    | "sqlFirst"
                    | "sqlComment"
            )
        )
}

/// 没有 WHERE 的 UPDATE / DELETE。看不出来时（引用了别处的片段、拼了一段文本）不算。
pub(crate) fn writes_whole_table(text: &str, xml: &MapperXml, stmt: &XmlNode) -> bool {
    if !matches!(stmt.tag.as_str(), "update" | "delete") {
        return false;
    }
    let body = crate::xml::body_without_comments(text, stmt);
    // `<update>` 里也常写 TRUNCATE、DDL 和存储过程。
    let first = sql_ranges(&body)
        .first()
        .and_then(|&(start, end)| body[start..end].split_whitespace().next())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(first.as_str(), "update" | "delete") && !may_filter(text, xml, &body, 0)
}

fn may_filter(text: &str, xml: &MapperXml, body: &str, depth: usize) -> bool {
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
            let id = crate::xml::attribute(tag, "refid").unwrap_or("");
            let mut fragments = xml.fragments.iter();
            fragments
                .find(|f| f.attr_value("id") == Some(id))
                .is_none_or(|f| {
                    let body = crate::xml::body_without_comments(text, f);
                    may_filter(text, xml, &body, depth + 1)
                })
        })
}

/// `test` 里和空字符串的比较：名字、比较表达式的位置。
fn empty_string_comparisons(stmt: &XmlNode) -> Vec<(String, usize, usize)> {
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
                let start = crate::text::after_last(left, |c| {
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

fn is_numeric(ty: &str) -> bool {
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
    for (start, label) in crate::wrapper::null_condition_calls(&doc.text) {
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
    let expected: Vec<&Method> = java
        .methods
        .iter()
        .filter(|m| m.is_abstract() && !m.has_annotation_sql())
        .collect();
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

pub fn xml_symbols(doc: &Document) -> Vec<openidea_plugin::language_features::DocumentSymbol> {
    use openidea_plugin::language_features::DocumentSymbol;
    let Some(xml) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    xml.statements
        .iter()
        .filter_map(|s| {
            let id = s.attr("id")?;
            Some(DocumentSymbol {
                name: id.value.clone(),
                detail: s.tag.clone(),
                kind: "method".into(),
                range: lines.range(s.start, s.end),
                selection_range: lines.range(id.value_start, id.value_end),
                parent: None,
            })
        })
        .collect()
}

pub fn java_symbols(doc: &Document) -> Vec<openidea_plugin::language_features::DocumentSymbol> {
    use openidea_plugin::language_features::DocumentSymbol;
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    java.methods
        .iter()
        .map(|m| DocumentSymbol {
            name: m.name.clone(),
            detail: m.return_type.clone(),
            kind: "method".into(),
            range: lines.range(m.start, m.end),
            selection_range: lines.range(m.name_start, m.name_end),
            parent: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::providers::Providers;

    #[test]
    fn java_method_word_matches_statement_id() {
        let java = concat!(
            "package com.nrxt.sdcc.mapper.area;\n\n",
            "import com.nrxt.sdcc.entity.po.area.ProvincePo;\n",
            "import org.apache.ibatis.annotations.Mapper;\n",
            "import java.util.List;\n\n",
            "/**\n * 省市业务mapper\n *\n * @author tangwei\n */\n",
            "@Mapper\npublic interface AreaMapper {\n",
            "    List<ProvincePo> selectProvince();\n}\n"
        );
        let ty = parse_java(java).unwrap();
        assert!(ty.is_mapper(), "应识别为 Mapper");
        // 类型前的注解必须能被解析出来，否则 Mapper 识别与跳转都会失效。
        assert_eq!(ty.annotations.len(), 1);
        assert_eq!(ty.annotations[0].name, "Mapper");
        assert_eq!(ty.methods.len(), 1);
        assert_eq!(ty.methods[0].name, "selectProvince");
        let xml = "<mapper namespace=\"com.x.AreaMapper\">\n  <select id=\"selectProvince\">x</select>\n</mapper>";
        let parsed = parse_mapper(xml).unwrap();
        assert!(parsed.statement("selectProvince").is_some());
    }

    #[test]
    fn mapper_completion_and_missing_statement_diagnostic() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/Demo.java",
            "package example;\npublic class Demo {\n  @TableId\n  private Long id;\n}",
        );
        let source = "package example;\n@Mapper public interface DemoMapper extends BaseMapper<Demo> {\n  void findById(Long id);\n  selectB\n}";
        mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
        let doc = mock.provider_document().unwrap();
        let at = source.find("selectB").unwrap() + "selectB".len();
        let list =
            FeatureProvider.completion_list(&doc, crate::text::range(source, at, at).start, None);
        assert!(list.incomplete);
        assert!(list.items.iter().any(|item| item.label == "selectBy"));
        let diagnostics = java_diagnostics(&doc);
        assert!(
            diagnostics
                .iter()
                .any(|item| item.message.contains("findById"))
        );
    }

    /// 把 `|` 当作光标，返回演示 Mapper XML 在该处的提示。
    fn xml_labels(statement: &str) -> Vec<String> {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file(
            "/p/a/Order.java",
            "package a;\npublic class Order {\n  private Long id;\n  private String orderNo;\n}",
        );
        mock.add_file("/p/a/OrderMapper.java", "package a;\npublic interface OrderMapper extends BaseMapper<Order> {\n  int close(@Param(\"key\") Long id);\n  int save(Order order);\n  int all(List<Order> list);\n}");
        let source = format!("<mapper namespace=\"a.OrderMapper\">\n{statement}\n</mapper>");
        let at = source.find('|').unwrap();
        let source = source.replacen('|', "", 1);
        mock.open_editor("/p/OrderMapper.xml", "xml", &source, &[]);
        let doc = mock.provider_document().unwrap();
        xml_completion(&doc, at)
            .into_iter()
            .map(|i| i.label)
            .collect()
    }

    #[test]
    fn placeholders_offer_the_statement_parameters() {
        let close = |body: &str| {
            xml_labels(&format!(
                "<update id=\"close\">\n  update t where id = {body}\n</update>"
            ))
        };
        assert_eq!(close("#{k|}"), ["key"]);
        assert_eq!(close("#{|}"), ["key"]);
        assert_eq!(close("#{|"), ["key"]);
        assert_eq!(close("#{key} and x = |"), Vec::<String>::new());
        let save = xml_labels("<insert id=\"save\">\n insert into t values (#{|})\n</insert>");
        assert_eq!(save, ["id", "orderNo"]);
        let all = xml_labels(
            "<insert id=\"all\">\n<foreach collection=\"list\" item=\"it\">\n(#{|})\n</foreach>\n</insert>",
        );
        assert!(
            all.contains(&"it".to_owned()) && all.contains(&"it.orderNo".to_owned()),
            "{all:?}"
        );
    }

    #[test]
    fn result_map_properties_offer_the_entity_fields() {
        let of = |tag: &str| {
            xml_labels(&format!(
                "<resultMap id=\"m\" type=\"a.Order\">\n  {tag}\n</resultMap>"
            ))
        };
        assert_eq!(
            of("<result column=\"x\" property=\"o|\"/>"),
            ["id", "orderNo"]
        );
        assert_eq!(of("<result column=\"|\"/>"), ["id", "order_no"]);
    }

    #[test]
    fn a_bare_method_name_offers_the_smart_sql_action() {
        let mock = MockHost::install();
        let source = "package example.mapper;\npublic interface DemoMapper {\n  selectById\n  int other();\n}";
        mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
        let doc = mock.provider_document().unwrap();
        let at = source.find("selectById").unwrap() + 3;
        let actions = java_code_actions(&doc, crate::text::range(source, at, at));
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].data.as_deref(), Some("smart-sql:selectById"));
    }

    #[test]
    fn param_action_resolves_to_editor_edits() {
        let mock = MockHost::install();
        let source =
            "package example;\n@Mapper interface DemoMapper { void find(String name, int age); }";
        mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
        let doc = mock.provider_document().unwrap();
        let caret = crate::text::range(source, source.find("find(").unwrap(), source.len()).start;
        let actions = FeatureProvider.code_actions(&doc, Range::new(caret, caret));
        let action = actions
            .into_iter()
            .find(|action| action.title.contains("@Param"))
            .unwrap();
        let resolved = FeatureProvider.resolve_code_action(&doc, action).unwrap();
        assert!(!resolved.edits.is_empty());
    }

    #[test]
    fn xml_completion_offers_project_class_names() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file("/p/m/src/main/java/a/b/UserDto.java", "");
        let source =
            "<mapper namespace=\"a.M\">\n<select id=\"x\" resultType=\"User\"></select></mapper>";
        mock.open_editor("/p/M.xml", "xml", source, &[]);
        let doc = mock.provider_document().unwrap();
        let items = xml_completion(&doc, source.find("User").unwrap() + 4);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "UserDto");
        assert_eq!(items[0].insert_text, "a.b.UserDto");
    }

    #[test]
    fn placeholders_complete_inside_embedded_sql() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file(
            "/p/a/DemoMapper.java",
            "package a;\npublic interface DemoMapper {\n  int f(Long key);\n}",
        );
        let xml = "<mapper namespace=\"a.DemoMapper\">\n<update id=\"f\">update t where id = #{k}</update></mapper>";
        mock.add_file("/p/M.xml", xml);
        let at = xml.find("#{k").unwrap() + 3;
        let doc = Document {
            path: "/p/M.xml".into(),
            language: "sql".into(),
            version: 1,
            text: xml.replace(|c| c != '\n', " "),
        };
        let items = FeatureProvider.completion(&doc, range(xml, at, at).start, None);
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["key"]);
    }

    #[test]
    fn known_names_are_not_reported_as_unknown_parameters() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file("/p/a/DemoMapper.java", "package a;\npublic interface DemoMapper {\n  int f(@Param(\"key\") Long id, @Param(\"rows\") List<A> rows);\n  int one(Long id);\n  int bad(@Param(\"a\") Long a);\n  int all();\n}");
        let xml = "<mapper namespace=\"a.DemoMapper\">\n<update id=\"f\">update t where id = #{key} and x = #{param2} ${@a.B@c(key)} <bind name=\"b\" value=\"1\"/> #{b}\n<foreach collection=\"rows\" item=\"row\" index=\"i\">#{row.id} #{i}<foreach collection=\"row.xs\" item=\"x\">#{x}</foreach></foreach></update>\n<update id=\"one\">update t where id = #{anything}</update>\n<update id=\"bad\">update t where a = #{b}</update>\n<update id=\"all\">update t</update></mapper>";
        mock.open_editor("/p/M.xml", "xml", xml, &[]);
        let doc = mock.provider_document().unwrap();
        let messages: Vec<_> = xml_diagnostics(&doc)
            .into_iter()
            .map(|d| d.message)
            .collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert!(messages[0].contains("文本直拼"));
        assert!(messages[1].contains("无法解析参数 b"));
        assert!(messages[2].contains("没有 WHERE"));
    }

    #[test]
    fn xml_diagnostics_report_unknown_statement_parameter() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/AreaMapper.java",
            "package example; @Mapper interface AreaMapper { void find(@Param(\"id\") Long id); }",
        );
        let text = "<mapper namespace=\"example.AreaMapper\"><select id=\"find\">SELECT * FROM t WHERE a = #{missing}</select></mapper>";
        mock.open_editor("/project/AreaMapper.xml", "xml", text, &[]);
        let doc = mock.provider_document().unwrap();
        let found = xml_diagnostics(&doc);
        assert!(found.iter().any(|item| item.message.contains("missing")));
    }

    #[test]
    fn xml_gutter_actions_only_attach_to_select_statements() {
        let text = concat!(
            "<mapper namespace=\"example.DemoMapper\">\n",
            "  <select id=\"findUser\">SELECT 1</select>\n",
            "  <insert id=\"insertUser\">INSERT INTO t VALUES (1)</insert>\n",
            "  <update id=\"updateUser\">UPDATE t SET a = 1</update>\n",
            "  <delete id=\"deleteUser\">DELETE FROM t</delete>\n",
            "</mapper>"
        );
        let doc = LanguageDocument {
            path: "/project/DemoMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: text.into(),
        };
        let actions = xml_gutter_actions(&doc);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].argument.as_deref(), Some("findUser"));
        assert_eq!(actions[0].command, "run-sql-statement");
    }

    #[test]
    fn xml_inspections_flag_raw_interpolation_missing_where_and_numeric_test() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/AreaMapper.java",
            "package example;\n@Mapper interface AreaMapper {\n  void updateById(Integer id, String name);\n  void deleteAll();\n  void findById(Integer id);\n}\n",
        );
        let text = concat!(
            "<mapper namespace=\"example.AreaMapper\">\n",
            "  <update id=\"updateById\">UPDATE t SET name = '${name}' WHERE id = #{id}</update>\n",
            "  <delete id=\"deleteAll\">DELETE FROM t</delete>\n",
            "  <select id=\"findById\">SELECT * FROM t <where><if test=\"id != ''\">AND id = #{id}</if></where></select>\n",
            "</mapper>"
        );
        mock.open_editor("/project/AreaMapper.xml", "xml", text, &[]);
        let doc = mock.provider_document().unwrap();
        let found = xml_diagnostics(&doc);
        assert!(
            found
                .iter()
                .any(|d| d.code.as_deref() == Some("mybatisx.raw-interpolation"))
        );
        assert!(
            found
                .iter()
                .any(|d| d.code.as_deref() == Some("mybatisx.missing-where"))
        );
        assert!(
            found
                .iter()
                .any(|d| d.code.as_deref() == Some("mybatisx.numeric-empty-string"))
        );
    }

    #[test]
    fn typed_call_jumps_from_service_to_xml_statement() {
        let mock = MockHost::install();
        let mapper_path = "/project/src/main/java/example/UserMapper.java";
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        mock.add_file(
            mapper_path,
            "package example;\n@Mapper public interface UserMapper { User findByName(String name); }\n",
        );
        mock.add_file(
            xml_path,
            "<mapper namespace=\"example.UserMapper\"><select id=\"findByName\">SELECT * FROM t</select></mapper>",
        );
        let service = "package example;\npublic class UserService {\n  private UserMapper userMapper;\n  void run(String name) { userMapper.findByName(name); }\n}\n";
        mock.open_editor(
            "/project/src/main/java/example/UserService.java",
            "java",
            service,
            &[],
        );
        let doc = mock.provider_document().unwrap();
        let at = crate::text::range(
            service,
            service.find("findByName").unwrap() + 1,
            service.len(),
        )
        .start;
        let locations = FeatureProvider.definition(&doc, at);
        assert!(
            locations.iter().any(|location| location.path == xml_path),
            "应跳转到 XML 语句，实际：{locations:?}"
        );
    }

    #[test]
    fn result_map_property_jumps_to_entity_field() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/src/main/java/example/UserMapper.java",
            "package example;\n@Mapper public interface UserMapper { User findById(Long id); }\n",
        );
        let entity_path = "/project/src/main/java/example/User.java";
        mock.add_file(
            entity_path,
            "package example;\npublic class User {\n  private String userName;\n}\n",
        );
        let text = concat!(
            "<mapper namespace=\"example.UserMapper\">\n",
            "  <resultMap id=\"BaseResultMap\" type=\"example.User\">\n",
            "    <result column=\"user_name\" property=\"userName\"/>\n",
            "  </resultMap>\n",
            "  <select id=\"findById\" resultMap=\"BaseResultMap\">SELECT * FROM t</select>\n",
            "</mapper>"
        );
        mock.open_editor(
            "/project/src/main/resources/mapper/UserMapper.xml",
            "xml",
            text,
            &[],
        );
        let doc = mock.provider_document().unwrap();
        let at = crate::text::range(
            text,
            text.find("property=\"userName\"").unwrap() + 12,
            text.len(),
        )
        .start;
        let locations = FeatureProvider.definition(&doc, at);
        assert!(
            locations
                .iter()
                .any(|location| location.path == entity_path),
            "property 应跳转到实体字段，实际：{locations:?}"
        );
    }

    #[test]
    fn generate_statement_code_action_returns_xml_insert_edit() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/src/main/java/example/UserMapper.java",
            "package example;\n@Mapper public interface UserMapper { User findByName(String name); }\n",
        );
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        mock.add_file(
            xml_path,
            "<mapper namespace=\"example.UserMapper\">\n</mapper>",
        );
        let java = "package example;\n@Mapper public interface UserMapper {\n  User findByName(String name);\n}\n";
        mock.open_editor(
            "/project/src/main/java/example/UserMapper.java",
            "java",
            java,
            &[],
        );
        let doc = mock.provider_document().unwrap();
        let caret =
            crate::text::range(java, java.find("findByName").unwrap() + 1, java.len()).start;
        let actions = FeatureProvider.code_actions(&doc, Range::new(caret, caret));
        let action = actions
            .into_iter()
            .find(|action| action.data.as_deref() == Some("generate-xml:findByName"))
            .expect("应提供生成 XML 语句的代码操作");
        let resolved = FeatureProvider.resolve_code_action(&doc, action).unwrap();
        assert_eq!(resolved.edits.len(), 1);
        assert_eq!(resolved.edits[0].0, xml_path);
        assert!(resolved.edits[0].1[0].text.contains("id=\"findByName\""));
    }

    #[test]
    fn wrapper_null_condition_reports_diagnostic() {
        let mock = MockHost::install();
        let source = "package example;\nclass Svc {\n  void f() {\n    LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();\n    w.eq(User::getName, null);\n  }\n}\n";
        mock.open_editor("/project/Svc.java", "java", source, &[]);
        let doc = mock.provider_document().unwrap();
        let found = java_diagnostics(&doc);
        assert!(
            found
                .iter()
                .any(|d| d.code.as_deref() == Some("mybatisx.wrapper-null")),
            "应报告 eq(col, null)，实际：{found:?}"
        );
    }

    /// 在真实项目上统计检查结果，找误报：`MYBATIS_PROJECT=目录 cargo test real_project -- --ignored --nocapture`。
    #[test]
    #[ignore = "needs MYBATIS_PROJECT"]
    fn real_project_inspections() {
        let root = std::env::var("MYBATIS_PROJECT").unwrap().replace('\\', "/");
        let mock = MockHost::install();
        mock.set_project_root(Some(&root));
        let (mut dirs, mut files) = (vec![std::path::PathBuf::from(&root)], Vec::new());
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let (path, name) = (
                    entry.path(),
                    entry.file_name().to_string_lossy().into_owned(),
                );
                if path.is_dir() {
                    if !name.starts_with('.') && name != "target" && name != "test" {
                        dirs.push(path);
                    }
                } else if name.ends_with(".java") || name.ends_with(".xml") {
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    let path = path.to_string_lossy().replace('\\', "/");
                    mock.add_file(&path, &text);
                    files.push((path, text));
                }
            }
        }
        let xml: Vec<_> = files
            .iter()
            .filter(|(p, _)| p.ends_with(".xml"))
            .cloned()
            .collect();
        mock.on_search(move |query, _| {
            let matches = xml.iter().filter_map(|(path, text)| {
                let needle = if query.regex {
                    "namespace="
                } else {
                    query.pattern.as_str()
                };
                let line = text.lines().find(|line| line.contains(needle))?;
                Some((path, line))
            });
            Ok(openidea_plugin::TextSearch {
                matches: matches
                    .map(|(path, line)| openidea_plugin::TextMatch {
                        location: Location {
                            path: path.clone(),
                            range: Range::default(),
                        },
                        line: line.to_owned(),
                    })
                    .collect(),
                limit_hit: false,
            })
        });
        // 逐个文件跑一遍其余功能，记下会崩溃的。
        let mut crashed = std::collections::BTreeMap::<String, Vec<String>>::new();
        let mut run = |what: &str, path: &str, f: &dyn Fn()| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
                let name = path.rsplit('/').next().unwrap().to_owned();
                crashed.entry(what.to_owned()).or_default().push(name);
            }
        };
        for (path, text) in &files {
            use openidea_plugin::language_features::{Injections, LanguageFeatures};
            let language = if path.ends_with(".xml") {
                "xml"
            } else {
                "java"
            };
            let doc = LanguageDocument {
                path: path.clone(),
                language: language.into(),
                version: 1,
                text: text.clone(),
            };
            run("injections", path, &|| {
                crate::injection::MybatisInjections.injections(&doc);
            });
            run("symbols", path, &|| {
                crate::language::MybatisLanguage.document_symbols(&doc);
            });
            if language == "xml" {
                run("format", path, &|| {
                    crate::language::format_mapper(text);
                });
                run("gutter", path, &|| {
                    xml_gutter_actions(&doc);
                });
                run("sketch", path, &|| {
                    if let Some(xml) = parse_mapper(text) {
                        for statement in &xml.statements {
                            let _ = crate::sql_preview::sketch(text, &xml, statement);
                        }
                    }
                });
                // 每隔一段问一次补全，覆盖标签、属性、占位符和中文注释。
                run("completion", path, &|| {
                    let positions = text.char_indices().map(|(i, _)| i).step_by(997);
                    for at in positions.take(12) {
                        attribute_at(text, at);
                        placeholder_at(text, at);
                    }
                });
            } else {
                run("wrapper", path, &|| {
                    crate::wrapper::null_condition_calls(text);
                });
                if text.contains("Wrapper") {
                    run("wrapper-panel", path, &|| {
                        let params = serde_json::json!({ "path": path });
                        let _ = crate::view::analyze_wrappers(&params, &mock.invocation());
                    });
                }
            }
        }
        println!("crashed: {crashed:?}");
        // 面板快照走遍全部 Mapper，用来找中文等多字节字符引起的崩溃。
        let snapshot = crate::view::build_snapshot(&mock.invocation(), true);
        println!(
            "snapshot: mappers {}, xml {}, issues {}",
            snapshot["mappers"].as_array().unwrap().len(),
            snapshot["xmlMappers"].as_array().unwrap().len(),
            snapshot["issues"].as_array().map_or(0, Vec::len)
        );
        // 面板的动态 SQL 页：每条语句用页面给的默认参数渲染一次。
        let mut render = std::collections::BTreeMap::<String, Vec<String>>::new();
        for mapper in snapshot["xmlMappers"].as_array().unwrap() {
            for statement in mapper["statements"].as_array().unwrap() {
                let values = crate::sql_run::sample_params(
                    &mock.invocation(),
                    mapper["path"].as_str().unwrap(),
                    statement["id"].as_str().unwrap(),
                )
                .unwrap_or_default();
                let params = serde_json::json!({ "path": mapper["path"], "id": statement["id"], "params": values });
                let key = match crate::view::render_dynamic_sql(&params, &mock.invocation()) {
                    Ok(_) => "ok".to_owned(),
                    Err(e) => e.to_string().chars().take(22).collect(),
                };
                render
                    .entry(key)
                    .or_default()
                    .push(statement["id"].to_string());
            }
        }
        for (key, ids) in &render {
            println!(
                "dynamic {key}: {} {:?}",
                ids.len(),
                &ids[..ids.len().min(8)]
            );
        }
        // Wrapper 页：每条链渲染一次。
        let mut wrappers = std::collections::BTreeMap::<String, usize>::new();
        for (path, text) in files
            .iter()
            .filter(|(p, t)| p.ends_with(".java") && t.contains("Wrapper"))
        {
            for chain in crate::wrapper::analyze(text, path) {
                let params = serde_json::json!({ "chain": chain.to_json() });
                let out = crate::view::render_wrapper(&params, &mock.invocation()).unwrap();
                *wrappers.entry("chains".into()).or_default() += 1;
                for name in out["skipped"].as_array().unwrap() {
                    *wrappers.entry(format!("skipped {name}")).or_default() += 1;
                }
                for name in out["warnings"].as_array().unwrap() {
                    let short: String = name.as_str().unwrap().chars().take(16).collect();
                    *wrappers.entry(format!("warn {short}")).or_default() += 1;
                }
                if wrappers["chains"] % 400 == 1 {
                    println!(
                        "sample {}",
                        out["sql"]
                            .as_str()
                            .unwrap_or("")
                            .replace('\n', " ")
                            .chars()
                            .take(260)
                            .collect::<String>()
                    );
                }
            }
        }
        let mut top: Vec<_> = wrappers.into_iter().collect();
        top.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        println!("wrappers {:?}", &top[..top.len().min(16)]);
        let mut counts = std::collections::BTreeMap::<String, Vec<String>>::new();
        for (path, text) in files.iter().filter(|(p, _)| p.contains("Mapper.")) {
            let language = if path.ends_with(".xml") {
                "xml"
            } else {
                "java"
            };
            let doc = Document {
                path: path.clone(),
                language: language.into(),
                version: 1,
                text: text.clone(),
            };
            let found = if language == "xml" {
                xml_diagnostics(&doc)
            } else {
                java_diagnostics(&doc)
            };
            for d in found {
                let file = path.rsplit('/').next().unwrap();
                counts
                    .entry(format!("{language} {}", d.code.clone().unwrap_or_default()))
                    .or_default()
                    .push(format!("{file}:{} {}", d.range.start.line + 1, d.message));
            }
        }
        for (code, found) in counts {
            println!("{code}: {}", found.len());
            for line in found.iter().step_by((found.len() / 8).max(1)).take(9) {
                println!("    {line}");
            }
        }
    }
}
