//! 宿主来问时，按语言和位置交给上面各个文件。
use crate::features::actions::java_code_actions;
use crate::features::completion::{embedded_completion, java_completion, xml_completion};
use crate::features::navigation::{
    reference_targets, resolve_xml_property, result_property, typed_call_targets, usages,
    xml_targets,
};
use crate::project::java_files::JavaFile;
use crate::project::mappers::MapperMethods;
use crate::project::properties::{find_property, object_at};
use crate::syntax::java::{JavaType, parse_java};
use crate::syntax::text::{byte_at, range, word_span};
use crate::syntax::xml::{RefKind, object_scopes, parse_mapper};
use openidea_plugin::providers::{CodeAction, CompletionItem, CompletionList, Document, Providers};
use openidea_plugin::{Error, Location, NotificationLevel, Position, Range, TextEdit, host};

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
            "sql" => embedded_completion(doc, at).unwrap_or_default(),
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
                crate::codegen::method_name::insert::edits(&project, &doc.path, &doc.text, name)
                    .inspect_err(|e| {
                        // 被拒绝时由调用方统一说明。
                        if !matches!(e, Error::Denied(_)) {
                            host::notify(NotificationLevel::Warning, "MyBatisX", &e.to_string());
                        }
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
                .and_then(|project| {
                    crate::codegen::method_name::mapping::mapping_for(&project, &java, None)
                })
                .and_then(|mapping| {
                    crate::codegen::method_name::sql::annotation_sql_for(
                        &doc.text, method, &mapping,
                    )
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
            let edits = crate::codegen::statement::param_edits(&doc.text, &java, method);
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
            let (path, edits) = crate::codegen::statement::generate_statement_edits(
                &project, &doc.path, &java, method,
            )?;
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
        if let Some(class_name) = crate::syntax::xml::class_name_at(&doc.text, byte) {
            return host::project_of(&doc.path)
                .map(|project| {
                    crate::project::java_files::class_locations(&project, class_name, &doc.path)
                })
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

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
