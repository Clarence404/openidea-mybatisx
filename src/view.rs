//! MyBatisX Web 面板：JSON 快照和 RPC 桥接，页面资源位于 `web/`。
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::{HashMap, HashSet};

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, host};
use serde_json::{Value, json};

use crate::codegen::{self, GenSettings};
use crate::project::{MapperFile, load_mapper, mapper_entity_package, mapper_xmls, scan_mappers};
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
        Ok(View::message("MyBatisX"))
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
            "ready" => post(VIEW, &init_message(ctx, false)),
            "rpc" => {
                let id = message["id"].as_u64().unwrap_or(0);
                let method = message["method"].as_str().unwrap_or("");
                let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
                let _task = task_title(method).map(|title| host::begin_task(&title, false));
                let reply = match handle_rpc(method, &params, ctx) {
                    Ok(data) => json!({"op": "rpc-result", "id": id, "ok": true, "data": data}),
                    Err(error) => {
                        json!({"op": "rpc-result", "id": id, "ok": false, "error": error.to_string()})
                    }
                };
                post(VIEW, &reply);
            }
            _ => {}
        }
        Ok(())
    }
}

/// 面板打开后的第一条消息。
fn init_message(ctx: &Invocation, refresh: bool) -> Value {
    json!({
        "op": "init",
        "locale": host::locale(),
        "snapshot": build_snapshot(ctx, refresh),
    })
}

/// 宿主限制一条消息的大小。发不出去时改发一句原因，否则页面一直等下去。
pub fn post(view: &str, message: &Value) {
    post_with(message, |text| host::post_view_message(view, text));
}

fn post_with(message: &Value, send: impl Fn(&str) -> Result<(), Error>) {
    if send(&message.to_string()).is_ok() {
        return;
    }
    let failed = json!({
        "op": message["op"],
        "id": message["id"],
        "locale": message["locale"],
        "ok": false,
        "error": too_much().to_string(),
    });
    let _ = send(&failed.to_string());
}

fn too_much() -> Error {
    Error::Invalid(tr!("内容太多，显示不下", "This is too much to show"))
}

/// 打开面板，转到 `target` 指的地方。面板还没打开过时，宿主把消息留到页面加载完再给。
pub fn show(mut target: Value) -> Result<(), Error> {
    target["op"] = "show".into();
    host::reveal_view(VIEW)?;
    host::post_view_message(VIEW, &target.to_string()).map_err(|_| too_much())
}

/// 剪贴板里的日志放到面板里还原，没还原成的和原因也在那里。
pub fn show_clipboard_log() -> Result<(), Error> {
    let raw = clipboard_text()?;
    // 一条也认不出来时直接说原因，不打开面板。
    sql_log::parse_entries_detailed(&raw)?;
    show(json!({"tab": "sqllog", "raw": raw}))
}

fn clipboard_text() -> Result<String, Error> {
    host::read_clipboard()?
        .text
        .ok_or_else(|| Error::Invalid(tr!("剪贴板没有文本", "The clipboard has no text")))
}

/// 要扫描项目、连数据库的请求可能超过普通调用的 5 秒，任务期间放宽到 60 秒；标题显示在进度里。
fn task_title(method: &str) -> Option<String> {
    Some(match method {
        "wrapperChains" | "renderWrapper" => {
            tr!("MyBatisX: 分析 Wrapper", "MyBatisX: Reading wrappers")
        }
        "executeSql" => tr!("MyBatisX: 执行 SQL", "MyBatisX: Running SQL"),
        "openInDbConsole" => tr!("MyBatisX: 打开查询控制台", "MyBatisX: Opening the console"),
        "dynamicParams" => tr!("MyBatisX: 读取语句参数", "MyBatisX: Reading parameters"),
        "codegenConnect" => tr!("MyBatisX: 连接数据源", "MyBatisX: Connecting"),
        "codegenOptions" | "codegenSchemas" | "codegenTables" | "codegenTable" => {
            tr!("MyBatisX: 读取表结构", "MyBatisX: Reading tables")
        }
        "previewCode" => tr!("MyBatisX: 预览代码", "MyBatisX: Previewing code"),
        "generateCode" => tr!("MyBatisX: 生成代码", "MyBatisX: Generating code"),
        _ => return None,
    })
}

pub fn refresh_panel(ctx: &Invocation) -> Result<(), Error> {
    let message = init_message(ctx, true);
    host::reveal_view(VIEW)?;
    post(VIEW, &message);
    Ok(())
}

fn handle_rpc(method: &str, params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    match method {
        // 页面隔几秒问一次：语言换了要重画，generation 变了说明项目文件有改动。
        "status" => Ok(json!({
            "locale": host::locale(),
            "generation": ctx.project().map_or(0, |project| project.generation().unwrap_or(0)),
        })),
        "getSnapshot" => Ok(build_snapshot(ctx, false)),
        "refreshIndex" => Ok(build_snapshot(ctx, true)),
        "openPermissions" => {
            host::open_permissions()?;
            Ok(json!({"opened": true}))
        }
        "openLocation" => {
            let path = params["path"]
                .as_str()
                .ok_or_else(|| Error::Invalid(tr!("缺少文件路径", "The file path is missing")))?;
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
            let raw = clipboard_text()?;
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
            let source_id = params["sourceId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
            let sql = params["sql"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Error::Invalid(tr!("SQL 为空", "The SQL is empty")))?;
            let max_rows = params["maxRows"].as_u64().unwrap_or(100).min(1000) as u32;
            let result = crate::sql_run::execute_query(ctx, source_id, sql, max_rows)?;
            serde_json::to_value(result).map_err(|error| Error::Invalid(error.to_string()))
        }
        "openInDbConsole" => {
            let source_id = params["sourceId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
            crate::sql_run::open_console(ctx, source_id, params["sql"].as_str())?;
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
        "codegenOptions" => {
            // 没有权限时数据源列表是空的，要说缺哪项权限，不能让页面说没找到数据源。
            if let Some(project) = ctx.project()
                && let Err(error @ Error::Denied(_)) = project.connected_data_sources()
            {
                return Err(error);
            }
            codegen_options(ctx)
        }
        "codegenConnect" => {
            let name = params["name"].as_str().unwrap_or("");
            let source_id = crate::sql_run::connect_by_name(ctx, name)?;
            Ok(json!({"sourceId": source_id}))
        }
        "codegenSchemas" => codegen_schemas(params, ctx),
        "codegenTables" => codegen_tables(params, ctx),
        "codegenTable" => codegen_table(params, ctx),
        "previewCode" => codegen_preview(params, ctx, false),
        "generateCode" => codegen_preview(params, ctx, true),
        "statementText" => {
            let (source, _, statement) = find_statement(params, ctx)?;
            Ok(json!({"text": node_body(&source, &statement).trim()}))
        }
        "renderDynamicSql" => render_dynamic_sql(params, ctx),
        "dynamicParams" => {
            let path = params["path"].as_str().unwrap_or("");
            let id = params["id"].as_str().unwrap_or("");
            Ok(json!({"params": crate::sql_run::sample_params(ctx, path, id)?}))
        }
        "wrapperChains" => analyze_wrappers(params, ctx),
        "renderWrapper" => render_wrapper(params, ctx),
        "templates" => Ok(json!({"templates": templates::all()})),
        "previewTemplate" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid(tr!("缺少模板 id", "The template id is missing")))?;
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
                .ok_or_else(|| Error::Invalid(tr!("缺少模板 id", "The template id is missing")))?;
            let content = params["content"]
                .as_str()
                .ok_or_else(|| Error::Invalid(tr!("模板内容为空", "The template is empty")))?;
            templates::save(id, content)?;
            Ok(json!({"templates": templates::all()}))
        }
        "resetTemplate" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| Error::Invalid(tr!("缺少模板 id", "The template id is missing")))?;
            templates::reset(id)?;
            Ok(json!({"templates": templates::all()}))
        }
        _ => Err(Error::NotFound(method.into())),
    }
}

fn codegen_options(ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let sources: Vec<_> = crate::project::data_source_choices(&project)
        .into_iter()
        .map(|choice| {
            json!({
                "sourceId": choice.source.source_id,
                "name": choice.source.name,
                "driver": choice.source.driver,
                "connected": choice.connected,
            })
        })
        .collect();
    Ok(json!({
        "settings": GenSettings::load().to_json(),
        "sources": sources,
        "templates": templates::all(),
    }))
}

fn codegen_schemas(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    Ok(json!({"schemas": project.database_schemas(source_id)?}))
}

fn codegen_tables(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    Ok(json!({"tables": project.database_tables(source_id, schema)?}))
}

fn codegen_table(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据表", "Choose a table")))?;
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
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据表", "Choose a table")))?;
    let table = codegen::Table::read(&project, source_id, schema, table)?;
    let settings = GenSettings::from_json(params.get("settings").unwrap_or(&json!({})));
    let files = codegen::render_bundle(&project, &table, &settings)?;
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

pub(crate) fn render_dynamic_sql(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let (source, mapper, statement) = find_statement(params, ctx)?;
    let values = params.get("params").cloned().unwrap_or_else(|| json!({}));
    let sql = sql_preview::render_with_mapper(&source, &mapper, &statement, &values)?;
    Ok(json!({"sql": sql, "kind": statement.tag}))
}

/// 请求里的 `path` 和 `id` 指的语句，连同它所在的文件。
fn find_statement(params: &Value, ctx: &Invocation) -> Result<(String, MapperXml, XmlNode), Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let path = params["path"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "缺少 Mapper XML 路径",
                "The mapper XML path is missing"
            ))
        })?;
    let id = params["id"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("缺少语句 id", "The statement id is missing")))?;
    let source = project.read_file(path)?;
    let mapper = crate::xml::parse_mapper(&source).ok_or_else(|| {
        Error::Invalid(tr!(
            "无法解析 Mapper XML",
            "The mapper XML could not be parsed"
        ))
    })?;
    let statement = mapper.statement(id).cloned().ok_or_else(|| {
        Error::Invalid(tr!("找不到语句 {id}", "The statement {id} was not found"))
    })?;
    Ok((source, mapper, statement))
}

/// 收集 Wrapper 候选源文件：优先当前 Java 编辑器，其次扫描项目内包含 Wrapper 的文件。
fn wrapper_sources(params: &Value, ctx: &Invocation) -> Vec<(String, String)> {
    let mut files = Vec::new();
    if let Some(path) = params["path"].as_str().filter(|path| !path.is_empty())
        && let Some(project) = ctx.project()
        && let Ok(text) = project.read_file(path)
    {
        files.push((path.to_owned(), text));
        return files;
    }
    if let Some(editor) = ctx.editor()
        && editor.language() == "java"
        && let Ok(doc) = editor.document()
        && [
            "Wrapper",
            "lambdaQuery",
            "lambdaUpdate",
            "query().",
            "update().",
        ]
        .iter()
        .any(|word| doc.text.contains(word))
    {
        files.push((editor.path(), doc.text));
        return files;
    }
    let Some(project) = ctx.project() else {
        return files;
    };
    // 用宿主文本搜索先筛出含 Wrapper 的文件，避免逐个读取项目里所有 Java。
    let query = openidea_plugin::TextQuery {
        pattern: r"(Query|Update)Wrapper\b|\blambda(Query|Update)\(|\b(query|update)\(\)\s*\."
            .into(),
        regex: true,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.java".into()],
        exclude: vec![],
    };
    let mut candidates: Vec<String> = project
        .search_text(&query, 10_000)
        .map(|found| found.matches)
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.location.path)
        .collect();
    candidates.sort();
    candidates.dedup();
    for path in candidates.into_iter().take(1_000) {
        if let Ok(text) = project.read_file(&path) {
            files.push((path, text));
        }
    }
    files
}

/// 解析项目里实体类的表名与列映射，供 Wrapper 列名还原使用。
///
/// `path` 是写 Wrapper 的文件：同名实体按它的 import 区分。
fn wrapper_entities(
    project: &openidea_plugin::Project,
    names: &BTreeSet<String>,
    path: &str,
) -> HashMap<String, crate::wrapper::EntityInfo> {
    use crate::project::find_java_from;
    let source = project
        .read_file(path)
        .ok()
        .and_then(|text| crate::java::parse_java(&text));
    let mut map = HashMap::new();
    for name in names {
        let Some((_, ty)) = find_java_from(project, name, source.as_ref()) else {
            continue;
        };
        let mut info = crate::wrapper::entity_info(&ty);
        // id、逻辑删除等公共字段多半在父类里。
        let mut child = ty;
        for _ in 0..8 {
            let parent = child
                .superclass
                .as_deref()
                .and_then(|parent| find_java_from(project, parent, Some(&child)));
            let Some((_, parent)) = parent else {
                break;
            };
            info.add_fields(&parent);
            child = parent;
        }
        map.insert(name.clone(), info);
    }
    map
}

pub(crate) fn analyze_wrappers(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let sources = wrapper_sources(params, ctx);
    let mut chains = Vec::new();
    for (path, text) in &sources {
        chains.extend(crate::wrapper::analyze(text, path));
    }
    Ok(json!({
        "chains": chains.iter().map(crate::wrapper::Chain::to_json).collect::<Vec<_>>(),
        "files": sources.iter().map(|(path, _)| path).collect::<Vec<_>>(),
    }))
}

pub(crate) fn render_wrapper(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let chain = crate::wrapper::Chain::from_json(&params["chain"])
        .ok_or_else(|| Error::Invalid(tr!("缺少 Wrapper 链数据", "The wrapper data is missing")))?;
    let disabled: HashSet<String> = params["disabled"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut names = BTreeSet::new();
    names.insert(chain.entity.clone());
    let entities = ctx
        .project()
        .map(|project| wrapper_entities(&project, &names, &chain.path))
        .unwrap_or_default();
    let result = crate::wrapper::render(&chain, &entities, &disabled);
    Ok(result.to_json())
}

fn convert_log(log: &str, ignored_raw: &str) -> Result<Value, Error> {
    if log.trim().is_empty() {
        return Err(Error::Invalid(tr!(
            "请粘贴 MyBatis SQL 日志",
            "Paste a MyBatis SQL log"
        )));
    }
    let ignored: Vec<String> = ignored_raw
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    let outcome = sql_log::parse_entries_detailed(log)?;
    let format = outcome
        .entries
        .first()
        .map(|entry| entry.format)
        .unwrap_or("");
    let entries: Vec<_> = outcome
        .entries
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
                "format": entry.format,
            })
        })
        .collect();
    Ok(json!({
        "entries": entries,
        "summary": summary,
        "errors": outcome.errors,
        "format": format,
    }))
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

/// 面板快照缓存：按项目 generation 复用结果，避免每次打开面板都重扫全部 Mapper。
///
/// `refresh` 为真时忽略缓存重新扫描（用户点了「刷新索引」）。
pub(crate) fn build_snapshot(ctx: &Invocation, refresh: bool) -> Value {
    let Some(project) = ctx.project() else {
        return empty_snapshot();
    };
    let root = project.root().unwrap_or_default();
    let generation = project.generation().unwrap_or(0);
    // 检查结果里有文字，换了语言要重新生成。
    let cache_key = format!("{root}|{}", crate::i18n::is_zh());
    if !refresh
        && let Some(cached) = SNAPSHOT_CACHE
            .with(|cache| cache.borrow().clone())
            .as_ref()
            .filter(|(cached_root, cached_generation, _)| {
                cached_root == &cache_key && *cached_generation == generation
            })
            .map(|(_, _, snapshot)| snapshot.clone())
    {
        return cached;
    }
    // 大项目扫描会超过普通调用的 5 秒；每次汇报进度，宿主都重新给足时间和计算额度。
    let task = host::begin_task(
        &tr!("MyBatisX: 读取 Mapper", "MyBatisX: Reading mappers"),
        false,
    );
    let (mappers, cut) = list_mappers(&project, &task);
    let mut frameworks = BTreeSet::new();
    let mut mappers_json = Vec::new();
    let mut xml_json = Vec::new();
    let mut issues = Vec::new();
    let mut seen_xml = BTreeSet::new();

    for (index, mapper) in mappers.iter().enumerate() {
        if index % REPORT_EVERY == 0 {
            task.report(index as u32, Some(mappers.len() as u32), None);
        }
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
            "entityPackage": mapper_entity_package(&mapper.java),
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
                    &tr!(
                        "找到同名 XML，但 namespace 与 Mapper 全限定名不匹配",
                        "The XML of the same name has another namespace"
                    ),
                ));
            }
            None => {
                for method in crate::project::methods_to_write(&project, &mapper.java) {
                    issues.push(issue_json(
                        &mapper.java_path,
                        &mapper.java_text,
                        method.name_start,
                        method.name_end,
                        "warning",
                        "MB102",
                        &tr!(
                            "缺少 SQL：没有注解 SQL，也没有匹配 namespace 的 XML",
                            "No SQL: no annotation and no XML with this namespace"
                        ),
                    ));
                }
            }
            Some(xml) => {
                for method in crate::project::methods_to_write(&project, &mapper.java) {
                    if !mapper.has_statement(&method.name) {
                        issues.push(issue_json(
                            &mapper.java_path,
                            &mapper.java_text,
                            method.name_start,
                            method.name_end,
                            "warning",
                            "MB103",
                            &tr!(
                                "Mapper XML 缺少对应语句",
                                "No statement for this method in the mapper XML"
                            ),
                        ));
                    }
                }
                if let Some(path) = mapper.xml_path.as_deref() {
                    let methods = crate::project::MapperMethods::of(
                        &project,
                        crate::project::JavaFile {
                            path: mapper.java_path.clone(),
                            text: mapper.java_text.clone(),
                            java: mapper.java.clone(),
                        },
                    );
                    let orphans = crate::features::orphan_statements(
                        &project,
                        &methods,
                        xml,
                        &mapper.java.fqn,
                    );
                    for id in orphans.iter().filter_map(|statement| statement.attr("id")) {
                        issues.push(issue_json(
                            path,
                            &mapper.xml_text,
                            id.value_start,
                            id.value_end,
                            "warning",
                            "MB104",
                            &tr!(
                                "XML 语句没有对应的 Mapper 方法",
                                "No mapper method for this statement"
                            ),
                        ));
                    }
                    // MB105/MB106：`${}` 注入风险与缺少 WHERE 的写语句。
                    for statement in &xml.statements {
                        let body = node_body(&mapper.xml_text, statement);
                        // 正文从开始标签之后算起，偏移要加在正文起点上。
                        let body_at = opening_tag_end(&mapper.xml_text, statement.start)
                            .unwrap_or(statement.start);
                        for r in crate::xml::param_refs(body) {
                            if crate::features::is_raw_text(&r) {
                                issues.push(issue_json(
                                    path,
                                    &mapper.xml_text,
                                    body_at + r.start,
                                    body_at + r.end,
                                    "warning",
                                    "MB105",
                                    &tr!(
                                        "不建议使用 ${{}} 文本拼接，存在 SQL 注入风险",
                                        "${{}} pastes text into the SQL and allows SQL injection"
                                    ),
                                ));
                            }
                        }
                        if crate::features::writes_whole_table(&mapper.xml_text, xml, statement)
                            && let Some(attr) = statement.attr("id")
                        {
                            issues.push(issue_json(
                                path,
                                &mapper.xml_text,
                                attr.value_start,
                                attr.value_end,
                                "warning",
                                "MB106",
                                &tr!(
                                    "写语句没有 WHERE 条件，会作用到整张表",
                                    "No WHERE: this writes the whole table"
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }

    let sources: Vec<_> = crate::project::data_source_choices(&project)
        .into_iter()
        .map(|choice| choice.source)
        .collect();
    let default_dialect = sources
        .first()
        .map(|source| dialect_of(&source.driver))
        .unwrap_or("mysql");
    let snapshot = json!({
        "root": root,
        "detectedFrameworks": frameworks.into_iter().collect::<Vec<_>>(),
        "connectedSources": sources,
        "generation": generation,
        "mappers": mappers_json,
        "cut": cut,
        "xmlMappers": xml_json,
        "entities": [],
        "tables": [],
        "issues": issues,
        "templates": [],
        "defaultFramework": "auto",
        "defaultDialect": default_dialect,
    });
    SNAPSHOT_CACHE.with(|cache| {
        *cache.borrow_mut() = Some((cache_key.clone(), generation, snapshot.clone()));
    });
    snapshot
}

thread_local! {
    static SNAPSHOT_CACHE: RefCell<Option<(String, u64, Value)>> = const { RefCell::new(None) };
}

fn empty_snapshot() -> Value {
    json!({
        "root": "",
        "detectedFrameworks": [],
        "connectedSources": [],
        "generation": 0,
        "mappers": [],
        "cut": false,
        "xmlMappers": [],
        "entities": [],
        "tables": [],
        "issues": [],
        "templates": [],
        "defaultFramework": "auto",
        "defaultDialect": "mysql",
    })
}

/// 面板最多列出的 Mapper 数。
const MAX_MAPPERS: usize = 500;
/// 名字不是 `XxxMapper` 的文件最多读多少个来判断，免得 dao 包很大的项目一直读下去。
const MAX_CANDIDATES: usize = 1_000;
const MAX_JAVA_FILES: usize = 20_000;
/// 每处理这么多个文件汇报一次进度。
const REPORT_EVERY: usize = 50;

/// 面板里的 Mapper，以及是不是没列全。
///
/// 除了 `XxxMapper`，还有 `XxxDao`、在 mapper / dao 包下的，和 XML 的 namespace 指到的接口。
/// 逐个去找，几百个就会超时，所以只列一次 Java 文件，按路径挑出来再读。
fn list_mappers(project: &openidea_plugin::Project, task: &host::Task) -> (Vec<MapperFile>, bool) {
    let xmls = mapper_xmls(project);
    let mut mappers = scan_mappers(project, &xmls, MAX_MAPPERS as u32);
    let named: HashSet<String> = xmls
        .by_namespace
        .keys()
        .map(|namespace| format!("{}.java", namespace.replace('.', "/")))
        .collect();
    let known: HashSet<String> = mappers.iter().map(|m| m.java_path.clone()).collect();
    let files = project
        .find_files("**/*.java", MAX_JAVA_FILES as u32)
        .unwrap_or_default();
    let mut cut = files.len() >= MAX_JAVA_FILES;
    let mut rest: Vec<(u8, String)> = files
        .into_iter()
        .filter(|path| !known.contains(path))
        .filter_map(|path| Some((mapper_rank(&path.replace('\\', "/"), &named)?, path)))
        .collect();
    rest.sort();
    cut |= rest.len() > MAX_CANDIDATES;
    for (index, (_, path)) in rest.into_iter().take(MAX_CANDIDATES).enumerate() {
        if index % REPORT_EVERY == 0 {
            task.report(index as u32, None, None);
        }
        let Some(mapper) = load_mapper(project, &path, &xmls).filter(uses_mybatis) else {
            continue;
        };
        if mappers.len() >= MAX_MAPPERS {
            cut = true;
            break;
        }
        mappers.push(mapper);
    }
    mappers.sort_by(|a, b| a.java_path.cmp(&b.java_path));
    (mappers, cut)
}

/// 名字不是 `XxxMapper` 的，要有 XML、注解或实体才算：`XxxDao` 也可能是 JDBC、Hibernate 的接口，
/// 列进来会把它的每个方法都报成缺少 SQL。
fn uses_mybatis(mapper: &MapperFile) -> bool {
    let java = &mapper.java;
    java.name.ends_with("Mapper")
        || mapper.xml.is_some()
        || java.base_mapper_entity.is_some()
        || java.annotations.iter().any(|a| a.name == "Mapper")
        || java.methods.iter().any(|m| m.has_annotation_sql())
}

/// 这个 Java 文件像不像 Mapper：有 XML 的排最前，再看文件名，最后看包名。真假由 `load_mapper` 判断。
fn mapper_rank(path: &str, named: &HashSet<String>) -> Option<u8> {
    let has_xml = path
        .match_indices('/')
        .any(|(at, _)| named.contains(&path[at + 1..]));
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let name = file.strip_suffix(".java").unwrap_or(file);
    if has_xml {
        Some(0)
    } else if ["Mapper", "Dao", "DAO"].iter().any(|s| name.ends_with(s)) {
        Some(1)
    } else if dir
        .split('/')
        .any(|part| matches!(part, "mapper" | "mappers" | "dao"))
    {
        Some(2)
    } else {
        None
    }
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

pub fn node_body<'a>(source: &'a str, node: &XmlNode) -> &'a str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::views::{ViewEvent, Views};

    fn rpc(mock: &MockHost, id: u64, method: &str, params: Value) -> Value {
        let mut view = PanelView;
        let event = ViewEvent::Message(
            json!({"op": "rpc", "id": id, "method": method, "params": params}).to_string(),
        );
        let ctx = mock.invocation();
        view.handle("mybatis", event, &ctx).unwrap();
        let messages = mock.view_messages();
        let last = messages
            .iter()
            .rev()
            .find(|(name, _)| name == "mybatis")
            .expect("应回写 RPC 结果");
        let parsed: Value = serde_json::from_str(&last.1).unwrap();
        assert_eq!(parsed["ok"], true, "RPC {method} 失败: {parsed}");
        parsed["data"].clone()
    }

    #[test]
    fn wrapper_rpc_returns_chains_and_renders_with_toggles() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/src/main/java/com/example/validate/UserAccount.java",
            r#"package com.example.validate;

import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableName;

@TableName("user_account")
public class UserAccount {
    @TableId("id")
    private Long id;
    @TableField("user_id")
    private String userId;
    private String username;
    @TableField("real_name")
    private String realName;
    private String role;
    @TableField("user_type")
    private String userType;
}
"#,
        );
        let service = r#"package com.example.validate;

import com.baomidou.mybatisplus.core.conditions.query.LambdaQueryWrapper;
import com.baomidou.mybatisplus.core.toolkit.Wrappers;

public class UserQueryService {
    public void list(String username, boolean onlyAdmin) {
        LambdaQueryWrapper<UserAccount> wrapper = Wrappers.lambdaQuery();
        wrapper.select(UserAccount::getId, UserAccount::getUserId, UserAccount::getUsername,
                       UserAccount::getRealName, UserAccount::getRole, UserAccount::getUserType)
               .eq(onlyAdmin, UserAccount::getRole, "ADMIN")
               .like(StringUtils.isNotBlank(username), UserAccount::getUsername, username)
               .orderByAsc(UserAccount::getId)
               .last("LIMIT 10");
        userMapper.selectList(wrapper);
    }
}
"#;
        mock.open_editor(
            "/project/src/main/java/com/example/validate/UserQueryService.java",
            "java",
            service,
            &[],
        );
        let analysis = rpc(&mock, 1, "wrapperChains", json!({}));
        let chains = analysis["chains"].as_array().unwrap();
        assert_eq!(chains.len(), 1);
        let chain = &chains[0];
        assert_eq!(chain["entity"], "UserAccount");
        assert_eq!(chain["kind"], "select");
        assert_eq!(chain["toggles"].as_array().unwrap().len(), 2);
        let rendered = rpc(
            &mock,
            2,
            "renderWrapper",
            json!({"chain": chain, "disabled": []}),
        );
        let sql = rendered["sql"].as_str().unwrap();
        assert!(
            sql.starts_with(
                "SELECT id, user_id, username, real_name, role, user_type\nFROM user_account"
            ),
            "SQL: {sql}"
        );
        assert!(sql.contains("role = ?"));
        assert!(sql.contains("username LIKE ?"));
        assert!(sql.ends_with("ORDER BY id ASC\nLIMIT 10"));
        assert_eq!(rendered["params"].as_array().unwrap().len(), 2);

        let toggles: Vec<String> = chain["toggles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect();
        let disabled = rpc(
            &mock,
            3,
            "renderWrapper",
            json!({"chain": chain, "disabled": toggles}),
        );
        let sql = disabled["sql"].as_str().unwrap();
        assert!(!sql.contains("WHERE"), "关闭所有开关后不应有条件: {sql}");
    }

    #[test]
    fn sql_log_rpc_reports_errors_and_formats() {
        let mock = MockHost::install();
        let log = concat!(
            "Hibernate: select * from t_order where id = ? and status = ?\n",
            "binding parameter [1] as [BIGINT] - [42]\n",
            "binding parameter [2] as [VARCHAR] - [PAID]\n",
            "==>  Preparing: UPDATE t_order SET status = ? WHERE id = ?\n",
            "==> Parameters: only_one(String)\n",
        );
        let result = rpc(
            &mock,
            1,
            "convertSqlLog",
            json!({"log": log, "ignoredTables": ""}),
        );
        assert_eq!(result["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["entries"][0]["executableSql"],
            "select * from t_order where id = 42 and status = 'PAID'"
        );
        assert_eq!(result["entries"][0]["format"], "hibernate");
        let errors = result["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].as_str().unwrap().contains("第 2 条"));
    }

    #[test]
    fn codegen_lists_connected_sources_first_and_marks_the_rest() {
        let mock = MockHost::install();
        let root = mock.invocation().project().unwrap().root().unwrap();
        mock.add_file(
            ".openidea/data-sources.toml",
            "[[data-source]]\nid = \"a\"\nname = \"MyBatisX / a\"\ndriver = \"postgres\"\n[[data-source]]\nid = \"b\"\nname = \"b\"\ndriver = \"mysql\"\n",
        );
        mock.set_connected_data_sources(
            &root,
            vec![openidea_plugin::ConnectedDataSource {
                source_id: "b".into(),
                name: "b".into(),
                driver: "mysql".into(),
                database: None,
            }],
        );
        let options = codegen_options(&mock.invocation()).unwrap();
        let seen: Vec<_> = options["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["sourceId"].as_str().unwrap(),
                    s["connected"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(seen, [("b", true), ("a", false)]);
    }

    #[test]
    fn running_sql_from_the_panel_refuses_writes() {
        let mock = MockHost::install();
        let root = mock.invocation().project().unwrap().root().unwrap();
        mock.set_connected_data_sources(
            &root,
            vec![openidea_plugin::ConnectedDataSource {
                source_id: "b".into(),
                name: "b".into(),
                driver: "postgres".into(),
                database: None,
            }],
        );
        mock.set_database_query_result(&root, "b", "select 1", Default::default());
        let run = |sql: &str| {
            let params = json!({"sourceId": "b", "sql": sql});
            handle_rpc("executeSql", &params, &mock.invocation())
        };
        for sql in [
            "delete from t where id = 1",
            "UPDATE t SET a = 1",
            "select 1; delete from t",
            "with x as (delete from t returning *) select * from x",
        ] {
            let error = run(sql).unwrap_err().to_string();
            assert!(!error.contains("denied"), "{sql}: {error}");
        }
        assert!(run("select 1").is_ok());
    }

    #[test]
    fn codegen_lists_sources_of_the_project_configuration() {
        let mock = MockHost::install();
        // 若依的写法：url 在 druid.master 下面，slave 是空的。
        let yml = |db: &str| {
            format!(
                "spring:\n  datasource:\n    type: com.alibaba.druid.pool.DruidDataSource\n    druid:\n      master:\n        url: jdbc:mysql://localhost:3306/{db}?useSSL=false\n        username: demo\n      slave:\n        enabled: false\n        url:\n"
            )
        };
        mock.add_file(
            "ruoyi-admin/src/main/resources/application-dev.yml",
            &yml("shop-dev"),
        );
        mock.add_file(
            "ruoyi-admin/src/main/resources/application-prod.yml",
            &yml("shop"),
        );
        let options = codegen_options(&mock.invocation()).unwrap();
        let sources = options["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 1, "生产配置不列出：{sources:?}");
        assert_eq!(sources[0]["driver"], "mysql");
        assert_eq!(sources[0]["connected"], false);
        let name = sources[0]["name"].as_str().unwrap();
        assert!(
            name.starts_with("MyBatisX / ") && name.contains("application-dev.yml"),
            "{name}"
        );
    }

    #[test]
    fn issue_ranges_are_exact_next_to_chinese_text() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/issues"));
        mock.add_file(
            "/issues/a/UserMapper.java",
            "package a;\npublic interface UserMapper { void find(); }",
        );
        let xml = "<mapper namespace=\"a.UserMapper\">\n<select id=\"find\">\n select 1 -- 之后按后台排序\n order by ${sort} -- 排序后\n</select></mapper>";
        mock.add_file("/issues/r/User.xml", xml);
        mock.on_search(|_, _| {
            Ok(openidea_plugin::TextSearch {
                matches: vec![openidea_plugin::TextMatch {
                    location: openidea_plugin::Location {
                        path: "/issues/r/User.xml".into(),
                        range: Default::default(),
                    },
                    line: r#"<mapper namespace="a.UserMapper">"#.into(),
                }],
                limit_hit: false,
            })
        });
        let snapshot = build_snapshot(&mock.invocation(), true);
        let issue = snapshot["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["code"] == "MB105")
            .unwrap();
        assert_eq!(issue["range"]["start"], json!({"line": 3, "character": 10}));
        assert_eq!(issue["range"]["end"], json!({"line": 3, "character": 17}));
    }

    #[test]
    fn snapshot_lists_mapper_statements_and_is_stable() {
        let mock = MockHost::install();
        mock.on_search(|_, _| {
            Ok(openidea_plugin::TextSearch {
                matches: vec![openidea_plugin::TextMatch {
                    location: openidea_plugin::Location {
                        path: "src/main/resources/mapper/UserMapper.xml".into(),
                        range: Default::default(),
                    },
                    line: r#"<mapper namespace="example.UserMapper">"#.into(),
                }],
                limit_hit: false,
            })
        });
        mock.add_file(
            "src/main/java/example/UserMapper.java",
            "package example; @Mapper interface UserMapper { void find(); }",
        );
        mock.add_file(
            "src/main/resources/mapper/UserMapper.xml",
            "<mapper namespace=\"example.UserMapper\"><select id=\"find\">select 1</select></mapper>",
        );
        let ctx = mock.invocation();
        let snapshot = build_snapshot(&ctx, false);
        assert_eq!(snapshot["mappers"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["xmlMappers"][0]["statements"][0]["id"], "find");
        let again = build_snapshot(&ctx, false);
        assert_eq!(snapshot, again, "同一 generation 应复用缓存结果");
        let refreshed = build_snapshot(&ctx, true);
        assert_eq!(refreshed["mappers"].as_array().unwrap().len(), 1);
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod panel_tests;
