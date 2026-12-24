//! 编辑器功能：定义跳转、补全、诊断、代码操作与行标记。
use std::collections::BTreeSet;

use openidea_plugin::language_features::{Document as LanguageDocument, GutterAction};
use openidea_plugin::providers::{
    CodeAction, CompletionItem, CompletionKind, Document, LineMarker, Providers,
};
use openidea_plugin::{
    Diagnostic, Error, Location, NotificationLevel, Position, Range, Severity, TextEdit, host,
};

use crate::java::{JavaType, Method, parse_java};
use crate::naming::{parse_method_name, where_clause};
use crate::project::{
    base_type, find_java_by_namespace, find_xml, is_scalar, resolve_property, table_of,
};
use crate::text::{byte_at, line_of, range, word_span};
use crate::xml::{column_to_property, param_refs, parse_mapper, test_identifiers};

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
            "sql" => sql_completion(),
            _ => Vec::new(),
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
        if let Some(method_name) = data.strip_prefix("generate-sql:") {
            let Some(method) = java.methods.iter().find(|m| m.name == method_name) else {
                return Ok(action);
            };
            let Some(ann) = method.sql_annotation().map(|(_, a)| a) else {
                return Ok(action);
            };
            let entity = host::project_of(&doc.path).and_then(|project| {
                java.base_mapper_entity.as_deref().and_then(|name| {
                    crate::project::find_java_by_name(&project, name).map(|(_, t)| t)
                })
            });
            let Some(sql) = statement_sql(entity.as_ref(), method) else {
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
            let edits = crate::codegen::param_edits(&doc.text, method);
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
            let result =
                crate::codegen::generate_statement_edits(&project, &doc.path, &java, method)?;
            let Some((path, edits)) = result else {
                return Ok(action);
            };
            if let Some(edits) = edits {
                let mut resolved = action;
                resolved.edits = vec![(path, edits)];
                return Ok(resolved);
            }
            host::notify(
                NotificationLevel::Info,
                "MyBatisX-R 生成语句",
                &format!("已创建 {} 并生成语句 {}", path, method.name),
            );
            return Ok(action);
        }
        Ok(action)
    }

    fn line_markers(&mut self, doc: &Document) -> Vec<LineMarker> {
        match doc.language.as_str() {
            "java" => java_line_markers(doc),
            "xml" => xml_line_markers(doc),
            _ => Vec::new(),
        }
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
        let Some((java_path, java_text)) = find_java_by_namespace(&project, namespace) else {
            return Vec::new();
        };
        let Some(java) = parse_java(&java_text) else {
            return Vec::new();
        };
        if byte >= xml.namespace_start && byte <= xml.namespace_end {
            return vec![Location {
                path: java_path,
                range: range(&java_text, java.name_start, java.name_end),
            }];
        }
        // `<result column="X">` 里的列名跳转到实体字段。
        if let Some(column) = crate::xml::column_at(&doc.text, byte)
            && let Some(target) = resolve_xml_column(&project, &java, column)
        {
            return vec![target];
        }
        // `property="..."` 跳转到 resultMap 对应实体的字段或 getter。
        if let Some(property) = crate::xml::property_at(&doc.text, byte)
            && let Some(target) = resolve_xml_property_field(&project, &doc.text, byte, property)
        {
            return vec![target];
        }
        // `<association select="...">` / `<collection select="...">` 跳到同命名空间的语句 id。
        if let Some(select) = crate::xml::select_ref_at(&doc.text, byte) {
            let (target_ns, id) = match select.rsplit_once('.') {
                Some((ns, id)) => (Some(ns), id),
                None => (None, select),
            };
            let same_namespace = target_ns.is_none_or(|ns| Some(ns) == xml.namespace.as_deref());
            if same_namespace
                && let Some(stmt) = xml.statement(id)
                && let Some(id_attr) = stmt.attr("id")
            {
                return vec![Location {
                    path: doc.path.clone(),
                    range: range(&doc.text, id_attr.value_start, id_attr.value_end),
                }];
            }
        }
        for stmt in &xml.statements {
            let Some(id_attr) = stmt.attr("id") else {
                continue;
            };
            if byte >= stmt.start && byte <= stmt.end {
                let id = &id_attr.value;
                if byte >= id_attr.value_start
                    && byte <= id_attr.value_end
                    && let Some(method) = java.methods.iter().find(|m| &m.name == id)
                {
                    return vec![Location {
                        path: java_path,
                        range: range(&java_text, method.name_start, method.name_end),
                    }];
                }
                if let Some(method) = java.methods.iter().find(|m| &m.name == id)
                    && let Some(target) = resolve_xml_property(
                        &project, &java_path, &java_text, method, &doc.text, byte,
                    )
                {
                    return target;
                }
            }
        }
        Vec::new()
    }

    fn java_definition(&mut self, doc: &Document, byte: usize) -> Vec<Location> {
        let Some(project) = host::project_of(&doc.path) else {
            return Vec::new();
        };
        if let Some(targets) = typed_call_targets(&project, doc, byte)
            && !targets.is_empty()
        {
            return targets;
        }
        let Some(java) = parse_java(&doc.text) else {
            return Vec::new();
        };
        if !java.is_mapper() {
            return Vec::new();
        }
        let Some((word_start, word_end)) = word_span(&doc.text, byte) else {
            return Vec::new();
        };
        let word = &doc.text[word_start..word_end];
        if let Some(method) = java.methods.iter().find(|m| m.name == word)
            && let Some((path, xml_text)) = find_xml_text(&project, &java)
            && let Some(xml) = parse_mapper(&xml_text)
            && let Some(stmt) = xml.statement(&method.name)
            && let Some(id) = stmt.attr("id")
        {
            return vec![Location {
                path,
                range: range(&xml_text, id.value_start, id.value_end),
            }];
        }
        for ann in java
            .annotations
            .iter()
            .chain(java.methods.iter().flat_map(|m| m.annotations.iter()))
        {
            if byte >= ann.start && byte <= ann.end && ann.name == "Select" {
                let _ = ann;
            }
        }
        Vec::new()
    }
}

/// `<result property="x">` 跳转到 resultMap 实体的字段或 getter。
fn resolve_xml_property_field(
    project: &openidea_plugin::Project,
    text: &str,
    byte: usize,
    property: &str,
) -> Option<Location> {
    let ty = crate::xml::enclosing_result_map_type(text, byte)?;
    let simple = ty.rsplit('.').next().unwrap_or(&ty);
    let (path, java) = crate::project::find_java_by_name(project, simple)?;
    let source = project.read_file(&path).ok()?;
    if let Some(field) = java.fields.iter().find(|field| field.name == property) {
        return Some(Location {
            path,
            range: range(&source, field.name_start, field.name_end),
        });
    }
    let mut getter = String::from("get");
    let mut chars = property.chars();
    if let Some(first) = chars.next() {
        getter.extend(first.to_uppercase());
        getter.push_str(chars.as_str());
    }
    let is_getter = format!("is{property}");
    let method = java.methods.iter().find(|method| {
        method.name == getter
            || method.name == getter.to_ascii_lowercase()
            || method.name == is_getter
    })?;
    Some(Location {
        path,
        range: range(&source, method.name_start, method.name_end),
    })
}

/// 普通类里 `userMapper.findById(...)` 形式的方法调用直接跳转到 XML 语句 id。
fn typed_call_targets(
    project: &openidea_plugin::Project,
    doc: &Document,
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
    let simple = declared.rsplit('.').next().unwrap_or(&declared);
    let mappers = crate::project::scan_mappers(project, 500);
    let mapper = mappers.iter().find(|mapper| mapper.java.name == simple)?;
    let (xml_path, xml) = crate::project::find_xml(project, &mapper.java);
    let (Some(xml_path), Some(xml)) = (xml_path, xml) else {
        return None;
    };
    let statement = xml.statement(method_name)?;
    let id = statement.attr("id")?;
    let xml_text = project.read_file(&xml_path).ok()?;
    Some(vec![Location {
        path: xml_path,
        range: range(&xml_text, id.value_start, id.value_end),
    }])
}

/// 取光标所在的 Java 标识符区间（`text::word_span` 会把 `.` 当作单词字符，不适用于成员调用）。
fn ident_span(text: &str, byte: usize) -> Option<(usize, usize)> {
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

/// 在当前 Java 文本中查找变量声明对应的类型名（字段、参数、局部变量）。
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
        let candidate = candidate.rsplit('.').next().unwrap_or(candidate);
        if candidate.is_empty() || !candidate.chars().next().is_some_and(char::is_uppercase) {
            continue;
        }
        return Some(candidate.to_owned());
    }
    None
}

/// XML 列名跳转到实体字段：列名先按驼峰还原成属性名，找不到再按原名匹配。
fn resolve_xml_column(
    project: &openidea_plugin::Project,
    java: &JavaType,
    column: &str,
) -> Option<Location> {
    let entity = crate::project::entity_for_mapper(project, java).or_else(|| {
        java.base_mapper_entity
            .as_deref()
            .and_then(|name| crate::project::find_java_by_name(project, name).map(|(_, t)| t))
    })?;
    let property = column_to_property(column);
    let field = entity
        .fields
        .iter()
        .find(|f| f.name == property)
        .or_else(|| entity.fields.iter().find(|f| f.name == column))?;
    let (path, _) = crate::project::find_java_by_name(project, &entity.name)?;
    let source = project.read_file(&path).ok()?;
    Some(Location {
        path,
        range: range(&source, field.name_start, field.name_end),
    })
}

fn find_xml_text(project: &openidea_plugin::Project, java: &JavaType) -> Option<(String, String)> {
    let (path, _) = find_xml(project, java);
    let path = path?;
    let text = project.read_file(&path).ok()?;
    Some((path, text))
}

fn resolve_xml_property(
    project: &openidea_plugin::Project,
    java_path: &str,
    java_text: &str,
    method: &Method,
    text: &str,
    byte: usize,
) -> Option<Vec<Location>> {
    for r in param_refs(text) {
        if byte < r.start || byte > r.end {
            continue;
        }
        let (path, start, end) = resolve_property(project, method, &r.expr)?;
        if path.is_empty() {
            return Some(vec![Location {
                path: java_path.to_owned(),
                range: range(java_text, start, end),
            }]);
        }
        let entity_text = project.read_file(&path).ok()?;
        return Some(vec![Location {
            path,
            range: range(&entity_text, start, end),
        }]);
    }
    let test = test_identifiers(text);
    for (name, start, end) in test {
        if byte >= start
            && byte <= end
            && let Some(param) = method.params.iter().find(|p| p.name == name)
        {
            return Some(vec![Location {
                path: java_path.to_owned(),
                range: range(java_text, param.name_start, param.name_end),
            }]);
        }
    }
    None
}

fn xml_completion(doc: &Document, byte: usize) -> Vec<CompletionItem> {
    let (line_start, _) = crate::text::line_bounds(&doc.text, byte);
    let line = &doc.text[line_start..byte];
    let mut items = Vec::new();
    if line.trim_start().starts_with("</")
        || line.trim_start().starts_with('<') && !line.contains(' ')
    {
        for tag in [
            "select",
            "insert",
            "update",
            "delete",
            "resultMap",
            "sql",
            "include",
            "if",
            "foreach",
            "where",
            "set",
        ] {
            items.push(CompletionItem::new(tag, CompletionKind::Keyword));
        }
        return items;
    }
    if line.contains("resultType=\"") || line.contains("parameterType=\"") {
        if let Some(project) = host::project_of(&doc.path) {
            if let Ok(symbols) = project.symbols("", 0) {
                let _ = symbols;
            }
            if let Ok(paths) = project.find_files("**/*.java", 400) {
                let mut seen = BTreeSet::new();
                for path in paths {
                    let Some(name) = path
                        .rsplit('/')
                        .next()
                        .and_then(|f| f.strip_suffix(".java"))
                    else {
                        continue;
                    };
                    if !seen.insert(name.to_owned()) {
                        continue;
                    }
                    items.push(CompletionItem::new(name, CompletionKind::Class));
                }
            }
        }
        return items;
    }
    if line.contains("test=\"") {
        if let Some(xml) = parse_mapper(&doc.text)
            && let Some(project) = host::project_of(&doc.path)
            && let Some(ns) = xml.namespace.as_deref()
            && let Some((_, java_text)) = find_java_by_namespace(&project, ns)
            && let Some(java) = parse_java(&java_text)
        {
            for method in &java.methods {
                for param in &method.params {
                    let mut item = CompletionItem::new(&param.name, CompletionKind::Variable);
                    item.detail = Some(param.ty.clone());
                    items.push(item);
                }
            }
        }
        return items;
    }
    if (line.contains("#{") || line.contains("${"))
        && let Some(xml) = parse_mapper(&doc.text)
        && let Some(project) = host::project_of(&doc.path)
        && let Some(ns) = xml.namespace.as_deref()
        && let Some((_, java_text)) = find_java_by_namespace(&project, ns)
        && let Some(java) = parse_java(&java_text)
    {
        let stmt = xml
            .statements
            .iter()
            .find(|s| byte >= s.start && byte <= s.end)
            .and_then(|s| s.attr_value("id"))
            .and_then(|id| java.methods.iter().find(|m| m.name == id));
        if let Some(method) = stmt {
            for param in &method.params {
                items.push(CompletionItem::new(&param.name, CompletionKind::Variable));
                if let Some(ty) = crate::project::resolve_param_type(&project, param) {
                    for field in ty.fields {
                        let mut item = CompletionItem::new(
                            &format!("{}.{}", param.name, field.name),
                            CompletionKind::Field,
                        );
                        item.detail = Some(field.ty.clone());
                        items.push(item);
                    }
                }
            }
        }
    }
    items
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
    let line = &doc.text[line_start..byte];
    if !line
        .trim_start()
        .starts_with(|c: char| c.is_alphabetic() || c == '@')
    {
        return Vec::new();
    }
    let mut items = Vec::new();
    for (label, detail) in [
        ("selectById", "根据主键查询"),
        ("selectList", "条件列表查询"),
        ("selectPage", "分页查询"),
        ("insert", "插入一条记录"),
        ("updateById", "按主键更新"),
        ("deleteById", "按主键删除"),
        ("count", "统计数量"),
    ] {
        let mut item = CompletionItem::new(label, CompletionKind::Method);
        item.detail = Some(detail.into());
        items.push(item);
    }
    for ann in [
        "@Select", "@Insert", "@Update", "@Delete", "@Param", "@Mapper", "@Results",
    ] {
        items.push(CompletionItem::new(ann, CompletionKind::Keyword));
    }
    items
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
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end);
    if let Some(method) = method {
        if let Some((_, ann)) = method.sql_annotation()
            && ann.args.trim().is_empty()
        {
            out.push(CodeAction {
                title: "MyBatisX-R: 生成 SQL".into(),
                kind: Some("quickfix".into()),
                preferred: true,
                edits: vec![],
                data: Some(format!("generate-sql:{}", method.name)),
            });
        }
        // 光标处的抽象方法没有 XML 语句时，一键在 Mapper XML 中补上语句。
        if method.is_abstract()
            && method.sql_annotation().is_none()
            && let Some(project) = host::project_of(&doc.path)
        {
            let (_, xml) = find_xml(&project, &java);
            let missing = xml
                .as_ref()
                .is_none_or(|xml| xml.statement(&method.name).is_none());
            if missing {
                out.push(CodeAction {
                    title: "MyBatisX-R: 在 Mapper XML 中生成语句".into(),
                    kind: Some("quickfix".into()),
                    preferred: true,
                    edits: vec![],
                    data: Some(format!("generate-xml:{}", method.name)),
                });
            }
        }
        if method.params.len() > 1 && !method.params.iter().all(|p| p.has_annotation("Param")) {
            out.push(CodeAction {
                title: "MyBatisX-R: 生成 @Param 注解".into(),
                kind: Some("quickfix".into()),
                preferred: false,
                edits: vec![],
                data: Some(format!("params:{}", method.name)),
            });
        }
    }
    out
}

fn java_line_markers(doc: &Document) -> Vec<LineMarker> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    if !java.is_mapper() {
        return Vec::new();
    }
    let Some(project) = host::project_of(&doc.path) else {
        return Vec::new();
    };
    let Some((path, xml_text)) = find_xml_text(&project, &java) else {
        return Vec::new();
    };
    let Some(xml) = parse_mapper(&xml_text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for method in &java.methods {
        if let Some(stmt) = xml.statement(&method.name) {
            out.push(LineMarker {
                line: line_of(&doc.text, method.name_start),
                icon: Some("navigate".into()),
                tooltip: format!("跳转到 {}", stmt.attr_value("id").unwrap_or(&method.name)),
                target: Some(Location {
                    path: path.clone(),
                    range: range(&xml_text, stmt.start, stmt.start + 1),
                }),
            });
        }
    }
    out
}

fn xml_line_markers(doc: &Document) -> Vec<LineMarker> {
    let Some(xml) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let Some(project) = host::project_of(&doc.path) else {
        return Vec::new();
    };
    let Some(ns) = xml.namespace.as_deref() else {
        return Vec::new();
    };
    let Some((path, java_text)) = find_java_by_namespace(&project, ns) else {
        return Vec::new();
    };
    let Some(java) = parse_java(&java_text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for stmt in &xml.statements {
        let Some(id) = stmt.attr_value("id") else {
            continue;
        };
        let Some(method) = java.methods.iter().find(|m| m.name == id) else {
            continue;
        };
        out.push(LineMarker {
            line: line_of(&doc.text, stmt.start),
            icon: Some("navigate".into()),
            tooltip: format!("跳转到 {id}"),
            target: Some(Location {
                path: path.clone(),
                range: range(&java_text, method.name_start, method.name_end),
            }),
        });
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
    mapper
        .statements
        .iter()
        .filter(|statement| statement.tag.eq_ignore_ascii_case("select"))
        .filter_map(|statement| {
            let id = statement.attr_value("id")?;
            Some(GutterAction {
                line: line_of(&doc.text, statement.start),
                icon: Some("run".into()),
                tooltip: format!("运行 SQL：{id}"),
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
    let mut out = Vec::new();
    let Some(ns) = xml.namespace.as_deref() else {
        out.push(
            Diagnostic::new(
                Range::new(Position::default(), Position::new(0, 7)),
                Severity::Error,
                "Mapper XML 缺少 namespace",
            )
            .code("mybatisx.namespace"),
        );
        return out;
    };
    let Some((java_path, java_text)) = find_java_by_namespace(&project, ns) else {
        out.push(
            Diagnostic::new(
                range(&doc.text, xml.namespace_start, xml.namespace_end),
                Severity::Warning,
                format!("找不到 namespace 对应的 Mapper 接口：{ns}"),
            )
            .code("mybatisx.namespace"),
        );
        return out;
    };
    let Some(java) = parse_java(&java_text) else {
        return out;
    };
    for stmt in &xml.statements {
        let Some(id) = stmt.attr_value("id") else {
            out.push(
                Diagnostic::new(
                    range(&doc.text, stmt.start, stmt.name_end),
                    Severity::Error,
                    format!("<{}> 缺少 id", stmt.tag),
                )
                .code("mybatisx.statement-id"),
            );
            continue;
        };
        let Some(method) = java.methods.iter().find(|m| m.name == id) else {
            if let Some(attr) = stmt.attr("id") {
                out.push(
                    Diagnostic::new(
                        range(&doc.text, attr.value_start, attr.value_end),
                        Severity::Warning,
                        format!("接口 {} 中没有方法 {id}", java.name),
                    )
                    .code("mybatisx.statement-method"),
                );
            }
            continue;
        };
        let body = &doc.text[stmt.start..stmt.end];
        let mut known = BTreeSet::new();
        for param in &method.params {
            known.insert(param.name.clone());
        }
        for var in crate::xml::local_vars(body) {
            known.insert(var);
        }
        for r in param_refs(body) {
            let head = r.expr.split('.').next().unwrap_or("");
            if head.is_empty() || head == "item" || known.contains(head) {
                continue;
            }
            if method.params.len() == 1 && !is_scalar(base_type(&method.params[0].ty)) {
                continue;
            }
            let start = stmt.start + r.expr_start;
            let end = stmt.start + r.expr_end;
            out.push(
                Diagnostic::new(
                    range(&doc.text, start, end),
                    Severity::Warning,
                    format!(
                        "无法解析参数 {head}；可用参数：{}",
                        known.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .code("mybatisx.param"),
            );
        }
        xml_statement_inspections(doc, &project, stmt, body, method, &mut out);
    }
    let _ = java_path;
    out
}

/// Mapper XML 静态检查：`${}` 注入点、裸 UPDATE/DELETE、数值类型与空串比较。
fn xml_statement_inspections(
    doc: &Document,
    project: &openidea_plugin::Project,
    stmt: &crate::xml::XmlNode,
    body: &str,
    method: &Method,
    out: &mut Vec<Diagnostic>,
) {
    for r in param_refs(body) {
        if r.kind == '$' {
            out.push(
                Diagnostic::new(
                    range(&doc.text, stmt.start + r.start, stmt.start + r.end),
                    Severity::Warning,
                    format!(
                        "${} 是文本直拼，存在 SQL 注入风险；建议改用 #{{}} 参数占位符",
                        r.expr
                    ),
                )
                .code("mybatisx.raw-interpolation"),
            );
        }
    }
    if matches!(stmt.tag.as_str(), "update" | "delete") {
        let lower = body.to_ascii_lowercase();
        let has_where = lower.contains("where");
        if !has_where {
            out.push(
                Diagnostic::new(
                    range(&doc.text, stmt.name_start, stmt.name_end),
                    Severity::Warning,
                    format!("<{}> 没有 WHERE 条件，会作用到整张表", stmt.tag),
                )
                .code("mybatisx.missing-where"),
            );
        }
    }
    check_numeric_empty_tests(doc, project, stmt, method, out);
}

fn check_numeric_empty_tests(
    doc: &Document,
    project: &openidea_plugin::Project,
    stmt: &crate::xml::XmlNode,
    method: &Method,
    out: &mut Vec<Diagnostic>,
) {
    for node in &stmt.children {
        if node.tag == "if"
            && let Some(attr) = node.attr("test")
        {
            let test = attr.value.as_str();
            for pattern in ["!= ''", "!= \"\"", "!= ''", "!=''", "!=\"\""] {
                if let Some(pos) = test.find(pattern) {
                    let name = test[..pos]
                        .trim_end()
                        .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '.'))
                        .find(|part| !part.is_empty())
                        .unwrap_or("");
                    if !name.is_empty() && is_numeric_test_target(project, method, name) {
                        out.push(
                            Diagnostic::new(
                                range(&doc.text, attr.value_start, attr.value_end),
                                Severity::Warning,
                                format!(
                                    "{name} 是数值类型，`{pattern}` 会把 0 当成空值；建议改用 != null"
                                ),
                            )
                            .code("mybatisx.numeric-empty-string"),
                        );
                    }
                    break;
                }
            }
        }
        check_numeric_empty_tests(doc, project, node, method, out);
    }
}

fn is_numeric_test_target(project: &openidea_plugin::Project, method: &Method, name: &str) -> bool {
    let numeric = |ty: &str| {
        matches!(
            crate::project::base_type(ty),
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
    };
    let (head, property) = match name.split_once('.') {
        Some((head, rest)) => (head, Some(rest.split('.').next().unwrap_or(""))),
        None => (name, None),
    };
    let Some(param) = method.params.iter().find(|param| param.name == head) else {
        return false;
    };
    match property {
        None => numeric(&param.ty),
        Some(property) => crate::project::resolve_param_type(project, param)
            .and_then(|ty| ty.fields.into_iter().find(|field| field.name == property))
            .is_some_and(|field| numeric(&field.ty)),
    }
}

/// Java 诊断：Mapper 抽象方法是否已有 XML 或注解语句。
pub fn java_diagnostics(doc: &Document) -> Vec<Diagnostic> {
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    let mut wrapper_out = Vec::new();
    for (start, label) in crate::wrapper::null_condition_calls(&doc.text) {
        let method_len = label.split('(').next().map_or(0, str::len);
        wrapper_out.push(
            Diagnostic::new(
                range(&doc.text, start, start + method_len),
                Severity::Warning,
                format!("条件恒假/恒真：{label} 使用 null 比较，应改用 isNull/isNotNull"),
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
    let (_, xml) = find_xml(&project, &java);
    let mut out = wrapper_out;
    for method in &java.methods {
        if !method.is_abstract() || method.sql_annotation().is_some() {
            continue;
        }
        let exists = xml
            .as_ref()
            .is_some_and(|x| x.statement(&method.name).is_some());
        if !exists {
            out.push(
                Diagnostic::new(
                    range(&doc.text, method.name_start, method.name_end),
                    Severity::Warning,
                    format!("方法 {} 没有对应的 XML 语句或 SQL 注解", method.name),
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
    xml.statements
        .iter()
        .filter_map(|s| {
            let id = s.attr("id")?;
            Some(DocumentSymbol {
                name: id.value.clone(),
                detail: s.tag.clone(),
                kind: "method".into(),
                range: range(&doc.text, s.start, s.end),
                selection_range: range(&doc.text, id.value_start, id.value_end),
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
    java.methods
        .iter()
        .map(|m| DocumentSymbol {
            name: m.name.clone(),
            detail: m.return_type.clone(),
            kind: "method".into(),
            range: range(&doc.text, m.start, m.end),
            selection_range: range(&doc.text, m.name_start, m.name_end),
            parent: None,
        })
        .collect()
}

/// 生成方法对应的 SQL（供代码操作与命令共用）。
pub fn statement_sql(entity: Option<&JavaType>, method: &Method) -> Option<String> {
    let parsed = parse_method_name(&method.name)?;
    let table = entity
        .map(|e| table_of(e, ""))
        .unwrap_or_else(|| "table_name".into());
    let columns = entity
        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    let sql = match parsed.action.as_str() {
        "select" | "count" | "exists" => {
            let cols = if columns.is_empty() {
                "*".to_owned()
            } else {
                columns.join(", ")
            };
            let select = if parsed.action == "count" {
                "COUNT(*)".to_owned()
            } else if parsed.distinct {
                format!("DISTINCT {cols}")
            } else {
                cols
            };
            format!(
                "SELECT {select}\n        FROM {table}{}{}",
                where_clause(&parsed),
                crate::naming::order_clause(&parsed)
            )
        }
        "update" => {
            let sets: Vec<String> = columns
                .iter()
                .filter(|c| !parsed.conditions.iter().any(|cond| &cond.property == *c))
                .map(|c| format!("{c} = #{{{c}}}"))
                .collect();
            format!(
                "UPDATE {table}\n        SET {}{}",
                if sets.is_empty() {
                    "updated_at = NOW()".to_owned()
                } else {
                    sets.join(",\n            ")
                },
                where_clause(&parsed)
            )
        }
        "delete" => format!("DELETE FROM {table}{}", where_clause(&parsed)),
        _ => return None,
    };
    Some(sql)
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
        let source =
            "package example;\n@Mapper public interface DemoMapper { void findById(Long id); }";
        mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
        let doc = mock.provider_document().unwrap();
        let completion = FeatureProvider.completion(
            &doc,
            crate::text::range(source, source.find("findById").unwrap(), source.len()).start,
            None,
        );
        assert!(completion.iter().any(|item| item.label == "selectById"));
        let diagnostics = java_diagnostics(&doc);
        assert!(
            diagnostics
                .iter()
                .any(|item| item.message.contains("findById"))
        );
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
        mock.add_file(
            "/project/ProvincePo.java",
            "package example; class ProvincePo {}",
        );
        mock.add_file(
            "/project/AreaMapper.java",
            "package example; @Mapper interface AreaMapper { void find(); }",
        );
        let text = "<mapper namespace=\"example.AreaMapper\"><select id=\"find\" resultType=\"";
        mock.open_editor("/project/AreaMapper.xml", "xml", text, &[]);
        let doc = mock.provider_document().unwrap();
        let at = crate::text::range(text, text.len(), text.len()).start;
        let items = FeatureProvider.completion(&doc, at, None);
        assert!(items.iter().any(|item| item.label == "ProvincePo"));
    }

    #[test]
    fn xml_diagnostics_report_unknown_statement_parameter() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/AreaMapper.java",
            "package example; @Mapper interface AreaMapper { void find(Long id); }",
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
}
