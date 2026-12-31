//! 和网页说话：收到请求交给各页，再把结果发回去。页面在 `web/`。
use crate::codegen::templates;
use crate::panel::codegen::{
    codegen_options, codegen_preview, codegen_schemas, codegen_table, codegen_tables,
};
use crate::panel::dynamic_sql::{find_statement, render_dynamic_sql};
use crate::panel::mappers::build_snapshot;
use crate::panel::sql_log::{clipboard_text, convert_log};
use crate::panel::wrappers::{analyze_wrappers, render_wrapper};
use crate::syntax::xml::node_body;
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, host};
use serde_json::{Value, json};

pub const VIEW: &str = "mybatis";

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
pub fn init_message(ctx: &Invocation, refresh: bool) -> Value {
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

pub fn post_with(message: &Value, send: impl Fn(&str) -> Result<(), Error>) {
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

pub fn too_much() -> Error {
    Error::Invalid(tr!("内容太多，显示不下", "This is too much to show"))
}

/// 打开面板，转到 `target` 指的地方。面板还没打开过时，宿主把消息留到页面加载完再给。
pub fn show(mut target: Value) -> Result<(), Error> {
    target["op"] = "show".into();
    host::reveal_view(VIEW)?;
    host::post_view_message(VIEW, &target.to_string()).map_err(|_| too_much())
}

/// 要扫描项目、连数据库的请求可能超过普通调用的 5 秒，任务期间放宽到 60 秒；标题显示在进度里。
pub fn task_title(method: &str) -> Option<String> {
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

pub fn handle_rpc(method: &str, params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    match method {
        // 页面隔几秒问一次：语言换了要重画，generation 变了说明项目文件有改动。
        "status" => Ok(json!({
            "locale": host::locale(),
            "generation": ctx.project().map_or(0, |project| project.generation().unwrap_or(0)),
        })),
        "getSnapshot" => Ok(build_snapshot(ctx, false)),
        "refreshIndex" => Ok(build_snapshot(ctx, true)),
        "readMappers" => crate::panel::mappers::read(params, ctx),
        "mapperDetail" => crate::panel::mappers::detail(params, ctx),
        "mapperIssues" => crate::panel::mappers::issues(params, ctx),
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
            let result = crate::sql::run::execute_query(ctx, source_id, sql, max_rows)?;
            serde_json::to_value(result).map_err(|error| Error::Invalid(error.to_string()))
        }
        "openInDbConsole" => {
            let source_id = params["sourceId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
            crate::sql::run::open_console(ctx, source_id, params["sql"].as_str())?;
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
            let source_id = crate::config::connect::connect_by_name(ctx, name)?;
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
            Ok(json!({"params": crate::sql::params::sample_params(ctx, path, id)?}))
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

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
