//! MyBatisX-R Web 面板：JSON 快照和 RPC 桥接，页面资源位于 `web/`。
use std::collections::BTreeSet;

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, host};
use serde_json::{Value, json};

use crate::codegen::{self, GenSettings};
use crate::project::{MapperFile, scan_mappers};
use crate::sql_log;
use crate::sql_preview;
use crate::templates;
use crate::xml::{MapperXml, XmlNode};

const VIEW: &str = "mybatis";

#[derive(Default)]
pub struct PanelView;

impl Views for PanelView {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        Ok(View::message("MyBatisX-R"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if view != VIEW {
            return Ok(());
        }
        let ViewEvent::Message(raw) = event else {
            return Ok(());
        };
        let Ok(message) = serde_json::from_str::<Value>(&raw) else {
            return Ok(());
        };
        match message["op"].as_str().unwrap_or("") {
            "ready" => {
                let payload = json!({
                    "op": "init",
                    "locale": host::locale(),
                    "snapshot": build_snapshot(ctx),
                });
                let _ = host::post_view_message(VIEW, &payload.to_string());
            }
            "rpc" => {
                let id = message["id"].as_u64().unwrap_or(0);
                let method = message["method"].as_str().unwrap_or("");
                let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
                let reply = match handle_rpc(method, &params, ctx) {
                    Ok(data) => json!({"op": "rpc-result", "id": id, "ok": true, "data": data}),
                    Err(error) => {
                        json!({"op": "rpc-result", "id": id, "ok": false, "error": error.to_string()})
                    }
                };
                let _ = host::post_view_message(VIEW, &reply.to_string());
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn refresh_panel(ctx: &Invocation) -> Result<(), Error> {
    let payload = json!({
        "op": "init",
        "locale": host::locale(),
        "snapshot": build_snapshot(ctx),
    });
    host::reveal_view(VIEW)?;
    // 页面可能尚未 ready；此时 ready 消息会再取一次快照，不应让刷新命令失败。
    let _ = host::post_view_message(VIEW, &payload.to_string());
    Ok(())
}

fn handle_rpc(method: &str, params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    match method {
        "getSnapshot" | "refreshIndex" => Ok(build_snapshot(ctx)),
        "openPermissions" => {
            host::open_permissions()?;
            Ok(json!({"opened": true}))
        }
        "openSettings" => {
            host::open_settings(None)?;
            Ok(json!({"opened": true}))
        }
        "openLocation" => {
            let path = params["path"]
                .as_str()
                .ok_or_else(|| Error::Invalid("缺少文件路径".into()))?;
            let line = params["line"].as_u64().unwrap_or(0) as u32;
            let character = params["character"].as_u64().unwrap_or(0) as u32;
            host::open_location(path, line, character)?;
            Ok(json!({"opened": true}))
        }
        "convertSqlLog" => convert_log(
            params["log"].as_str().unwrap_or(""),
            params["ignoredTables"].as_str().unwrap_or(""),
        ),
        "readClipboardLog" => {
            let content = host::read_clipboard()?;
            let raw = content
                .text
                .ok_or_else(|| Error::Invalid("剪贴板没有文本".into()))?;
            let mut result = convert_log(&raw, params["ignoredTables"].as_str().unwrap_or(""))?;
            result["raw"] = Value::String(raw);
            Ok(result)
        }
        "copyText" => {
            let text = params["text"].as_str().unwrap_or("");
            host::copy_to_clipboard(text)?;
            Ok(json!({"copied": true}))
        }
        "executeSql" => {
            let project = ctx
                .project()
                .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
            let source_id = params["sourceId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
            let sql = params["sql"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Error::Invalid("SQL 为空".into()))?;
            let max_rows = params["maxRows"].as_u64().unwrap_or(100).min(1000) as u32;
            let result = project.database_execute_query(source_id, sql, Some(max_rows))?;
            serde_json::to_value(result).map_err(|error| Error::Invalid(error.to_string()))
        }
        "openInDbConsole" => {
            let project = ctx
                .project()
                .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
            let source_id = params["sourceId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
            let sql = params["sql"].as_str();
            project.database_open_console(source_id, sql, None)?;
            Ok(json!({"opened": true}))
        }
        "sendToOutput" => {
            let channel = params["channel"].as_str().unwrap_or("MyBatis SQL Log");
            if params["clear"].as_bool().unwrap_or(false) {
                host::output_clear(channel)?;
            }
            host::output_append(channel, params["text"].as_str().unwrap_or(""))?;
            host::output_reveal(channel)?;
            Ok(json!({"sent": true}))
        }
        "runCommand" => {
            let command = params["command"]
                .as_str()
                .ok_or_else(|| Error::Invalid("缺少命令 id".into()))?;
            let value = host::execute_command(command, None)?;
            Ok(json!({"result": value}))
        }
        "codegenOptions" => codegen_options(ctx),
        "codegenSchemas" => codegen_schemas(params, ctx),
        "codegenTables" => codegen_tables(params, ctx),
        "codegenTable" => codegen_table(params, ctx),
        "previewCode" => codegen_preview(params, ctx, false),
        "generateCode" => codegen_preview(params, ctx, true),
        "renderDynamicSql" => render_dynamic_sql(params, ctx),
        "templates" => Ok(json!({"templates": templates::all()})),
        "previewTemplate" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid("缺少模板 id".into()))?;
            let content = params["content"].as_str();
            let preview = match content {
                Some(content) => templates::preview_content(id, content)?,
                None => templates::preview(id)?,
            };
            Ok(json!({"content": preview}))
        }
        "saveTemplate" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid("缺少模板 id".into()))?;
            let content = params["content"]
                .as_str()
                .ok_or_else(|| Error::Invalid("模板内容为空".into()))?;
            templates::save(id, content)?;
            Ok(json!({"templates": templates::all()}))
        }
        "resetTemplate" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid("缺少模板 id".into()))?;
            templates::reset(id)?;
            Ok(json!({"templates": templates::all()}))
        }
        _ => Err(Error::NotFound(method.into())),
    }
}

fn codegen_options(ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let sources = crate::project::connected_data_sources(&project);
    Ok(json!({
        "settings": GenSettings::load().to_json(),
        "sources": sources,
        "templates": templates::all(),
    }))
}

fn codegen_schemas(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
    Ok(json!({"schemas": project.database_schemas(source_id)?}))
}

fn codegen_tables(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
    let schema = params["schema"].as_str().unwrap_or("");
    Ok(json!({"tables": project.database_tables(source_id, schema)?}))
}

fn codegen_table(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据表".into()))?;
    let info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
        source_id: source_id.to_owned(),
        catalog: None,
        schema: schema.to_owned(),
        table: table.to_owned(),
    })?;
    Ok(json!({"schema": info}))
}

fn codegen_preview(params: &Value, ctx: &Invocation, write: bool) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据源".into()))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("请选择数据表".into()))?;
    let info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
        source_id: source_id.to_owned(),
        catalog: None,
        schema: schema.to_owned(),
        table: table.to_owned(),
    })?;
    let settings = GenSettings::from_json(params.get("settings").unwrap_or(&json!({})));
    let files = codegen::render_bundle(&project, table, &info.columns, &settings)?;
    let results = if write {
        let merge_entity = params
            .get("mergeEntity")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        codegen::apply_bundle(&project, &files, merge_entity)?
    } else {
        Vec::new()
    };
    Ok(json!({
        "files": files.iter().map(|file| file.to_json()).collect::<Vec<_>>(),
        "results": results,
        "settings": settings.to_json(),
    }))
}

fn render_dynamic_sql(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let path = params["path"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("缺少 Mapper XML 路径".into()))?;
    let id = params["id"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid("缺少语句 id".into()))?;
    let source = project.read_file(path)?;
    let mapper = crate::xml::parse_mapper(&source)
        .ok_or_else(|| Error::Invalid("无法解析 Mapper XML".into()))?;
    let statement = mapper
        .statement(id)
        .ok_or_else(|| Error::Invalid(format!("找不到语句 {id}")))?;
    let values = params.get("params").cloned().unwrap_or_else(|| json!({}));
    let sql = sql_preview::render_with_mapper(&source, &mapper, statement, &values)?;
    Ok(json!({"sql": sql, "kind": statement.tag}))
}

fn convert_log(log: &str, ignored_raw: &str) -> Result<Value, Error> {
    if log.trim().is_empty() {
        return Err(Error::Invalid("请粘贴 MyBatis SQL 日志".into()));
    }
    let ignored: Vec<String> = ignored_raw
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    let entries: Vec<_> = sql_log::parse_entries(log)?
        .into_iter()
        .filter(|entry| !sql_log::references_ignored_table(&entry.executable_sql, &ignored))
        .collect();
    let summary = json!({
        "total": entries.len(),
        "selectCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "select").count(),
        "insertCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "insert").count(),
        "updateCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "update").count(),
        "deleteCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "delete").count(),
    });
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                "preparing": entry.preparing,
                "rawParameters": entry.parameters,
                "executableSql": entry.executable_sql,
                "kind": sql_kind(&entry.executable_sql),
            })
        })
        .collect();
    Ok(json!({"entries": entries, "summary": summary}))
}

fn sql_kind(sql: &str) -> &'static str {
    match sql
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "select" => "select",
        "insert" => "insert",
        "update" => "update",
        "delete" => "delete",
        _ => "other",
    }
}

fn build_snapshot(ctx: &Invocation) -> Value {
    let Some(project) = ctx.project() else {
        return empty_snapshot();
    };
    let root = project.root().unwrap_or_default();
    let mappers = scan_mappers(&project, 500);
    let mut frameworks = BTreeSet::new();
    let mut mappers_json = Vec::new();
    let mut xml_json = Vec::new();
    let mut issues = Vec::new();
    let mut seen_xml = BTreeSet::new();

    for mapper in &mappers {
        let framework = if mapper.java.base_mapper_entity.is_some()
            || mapper.java_text.contains("com.baomidou")
        {
            "mybatis-plus"
        } else {
            "mybatis"
        };
        frameworks.insert(framework.to_owned());
        let linked = linked_xml(mapper);
        let method_values: Vec<Value> = mapper
            .java
            .methods
            .iter()
            .map(|method| {
                let params: Vec<Value> = method
                    .params
                    .iter()
                    .map(|param| {
                        json!({
                            "name": param.name.as_str(),
                            "javaType": param.ty.as_str(),
                            "paramAnnotation": param.annotation("Param").and_then(|a| a.value()),
                        })
                    })
                    .collect();
                json!({
                    "name": method.name.as_str(),
                    "returnType": method.return_type.as_str(),
                    "range": range_json(&mapper.java_text, method.name_start, method.name_end),
                    "params": params,
                })
            })
            .collect();
        mappers_json.push(json!({
            "fqn": mapper.java.fqn.as_str(),
            "simpleName": mapper.java.name.as_str(),
            "path": mapper.java_path.as_str(),
            "language": "java",
            "framework": framework,
            "entityType": mapper.java.base_mapper_entity.as_deref(),
            "range": range_json(&mapper.java_text, mapper.java.name_start, mapper.java.name_end),
            "methods": method_values,
        }));

        if let (Some(xml), Some(path)) = (linked, mapper.xml_path.as_deref()) {
            let statements: Vec<Value> = xml
                .statements
                .iter()
                .map(|statement| {
                    let id = statement.attr_value("id").unwrap_or("");
                    json!({
                        "id": id,
                        "kind": statement.tag.as_str(),
                        "range": statement
                            .attr("id")
                            .map(|attr| range_json(&mapper.xml_text, attr.value_start, attr.value_end))
                            .unwrap_or_else(|| range_json(&mapper.xml_text, statement.start, statement.start)),
                        "rawBody": node_body(&mapper.xml_text, statement).trim(),
                        "resultType": statement.attr_value("resultType"),
                        "resultMap": statement.attr_value("resultMap"),
                    })
                })
                .collect();
            if seen_xml.insert(path.to_owned()) {
                xml_json.push(json!({
                    "path": path,
                    "namespace": xml.namespace.as_deref(),
                    "statements": statements,
                }));
            }
        }

        match linked {
            None if mapper.xml.is_some() => {
                issues.push(issue_json(
                    &mapper.java_path,
                    &mapper.java_text,
                    mapper.java.name_start,
                    mapper.java.name_end,
                    "warning",
                    "MB101",
                    "找到同名 XML，但 namespace 与 Mapper 全限定名不匹配",
                ));
            }
            None => {
                for method in mapper
                    .java
                    .methods
                    .iter()
                    .filter(|method| method.is_abstract() && !method.has_annotation_sql())
                {
                    issues.push(issue_json(
                        &mapper.java_path,
                        &mapper.java_text,
                        method.name_start,
                        method.name_end,
                        "warning",
                        "MB102",
                        "缺少 SQL：没有注解 SQL，也没有匹配 namespace 的 XML",
                    ));
                }
            }
            Some(xml) => {
                for method in mapper
                    .java
                    .methods
                    .iter()
                    .filter(|method| method.is_abstract() && !method.has_annotation_sql())
                {
                    if xml.statement(&method.name).is_none() {
                        issues.push(issue_json(
                            &mapper.java_path,
                            &mapper.java_text,
                            method.name_start,
                            method.name_end,
                            "warning",
                            "MB103",
                            "Mapper XML 缺少对应语句",
                        ));
                    }
                }
                if let Some(path) = mapper.xml_path.as_deref() {
                    for statement in &xml.statements {
                        let Some(id) = statement.attr_value("id") else {
                            continue;
                        };
                        if !mapper.java.methods.iter().any(|method| method.name == id) {
                            issues.push(issue_json(
                                path,
                                &mapper.xml_text,
                                statement
                                    .attr("id")
                                    .map_or(statement.start, |a| a.value_start),
                                statement
                                    .attr("id")
                                    .map_or(statement.start, |a| a.value_end),
                                "warning",
                                "MB104",
                                "XML 语句没有对应的 Mapper 方法",
                            ));
                        }
                    }
                }
            }
        }
    }

    let sources = crate::project::connected_data_sources(&project);
    let default_dialect = sources
        .first()
        .map(|source| dialect_of(&source.driver))
        .unwrap_or("mysql");
    json!({
        "root": root,
        "detectedFrameworks": frameworks.into_iter().collect::<Vec<_>>(),
        "connectedSources": sources,
        "mappers": mappers_json,
        "xmlMappers": xml_json,
        "entities": [],
        "tables": [],
        "issues": issues,
        "templates": [],
        "defaultFramework": "auto",
        "defaultDialect": default_dialect,
    })
}

fn empty_snapshot() -> Value {
    json!({
        "root": "",
        "detectedFrameworks": [],
        "connectedSources": [],
        "mappers": [],
        "xmlMappers": [],
        "entities": [],
        "tables": [],
        "issues": [],
        "templates": [],
        "defaultFramework": "auto",
        "defaultDialect": "mysql",
    })
}

fn linked_xml(mapper: &MapperFile) -> Option<&MapperXml> {
    mapper
        .xml
        .as_ref()
        .filter(|xml| xml.namespace.as_deref() == Some(&mapper.java.fqn))
}

fn range_json(text: &str, start: usize, end: usize) -> Value {
    let range = crate::text::range(text, start, end);
    json!({
        "start": {"line": range.start.line, "character": range.start.character},
        "end": {"line": range.end.line, "character": range.end.character},
    })
}

fn issue_json(
    path: &str,
    text: &str,
    start: usize,
    end: usize,
    severity: &str,
    code: &str,
    message: &str,
) -> Value {
    let range = range_json(text, start, end);
    json!({
        "path": path,
        "line": range["start"]["line"],
        "range": range,
        "severity": severity,
        "code": code,
        "message": message,
    })
}

fn node_body<'a>(source: &'a str, node: &XmlNode) -> &'a str {
    let Some(open_end) = opening_tag_end(source, node.start) else {
        return "";
    };
    let Some(close_start) = source[open_end..node.end]
        .rfind("</")
        .map(|offset| open_end + offset)
    else {
        return "";
    };
    &source[open_end..close_start]
}

fn opening_tag_end(source: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, ch) in source[start..].char_indices() {
        match quote {
            Some(expected) if ch == expected => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(start + offset + 1),
            None => {}
        }
    }
    None
}

fn dialect_of(driver: &str) -> &'static str {
    let driver = driver.to_ascii_lowercase();
    if driver.contains("oracle") {
        "oracle"
    } else if driver.contains("postgres") {
        "postgresql"
    } else if driver.contains("sqlserver") || driver.contains("mssql") {
        "sqlserver"
    } else {
        "mysql"
    }
}
