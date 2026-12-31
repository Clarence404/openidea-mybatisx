//! 运行 SQL 的两个弹窗：填参数，看结果。
use openidea_plugin::views::ViewEvent;
use openidea_plugin::{Error, Invocation, host};
use serde_json::{Value, json};

use crate::panel::bridge::post;
use crate::sql::run as sql_run;

/// 弹窗开着时记着的东西。插件闲置后会被回收，丢了就按弹窗带来的语句重新准备。
#[derive(Default)]
pub struct RunDialog {
    pending: Option<sql_run::PendingSqlRun>,
    last_result: Option<Value>,
}

impl RunDialog {
    /// 打开弹窗，填 Mapper 语句的参数。`argument` 是行号旁的按钮带来的语句。
    pub fn open(&mut self, ctx: &Invocation, argument: Option<&str>) -> Result<(), Error> {
        // 要读项目里的各个数据源配置；大项目或磁盘慢时会超过普通命令的 5 秒。
        let task = host::begin_task(&tr!("准备运行 SQL", "Preparing to run SQL"), false);
        let pending = sql_run::start_at_caret(ctx, argument)?;
        drop(task);
        let payload = sql_run::dialog_payload(&pending);
        self.pending = Some(pending);
        host::reveal_view("sql-params")?;
        let _ = host::post_view_message("sql-params", &payload.to_string());
        Ok(())
    }

    /// 处理 SQL 参数网页表单，并在提交后继续执行挂起的查询。
    pub fn handle_params(&mut self, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if event.closed() {
            self.pending = None;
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
                if let Some(pending) = self.pending.as_ref() {
                    let _ = host::post_view_message(
                        "sql-params",
                        &sql_run::dialog_payload(pending).to_string(),
                    );
                }
            }
            "preview" => {
                let reply = match self.preview_sql(ctx, &message) {
                    Ok(sql) => json!({"op": "preview", "sql": sql}),
                    Err(error) => json!({"op": "preview", "message": error.to_string()}),
                };
                let _ = host::post_view_message("sql-params", &reply.to_string());
            }
            "submit" => {
                let config = message["config"].as_str().unwrap_or("");
                let fields = message.get("params").cloned().unwrap_or(Value::Null);
                let path = message["path"].as_str().unwrap_or("");
                let id = message["statementId"].as_str().unwrap_or("");
                // 连接和查询可能超过普通调用的 5 秒；任务期间放宽到 60 秒。
                let task = host::begin_task(&tr!("运行 SQL：{id}", "Run SQL: {id}"), false);
                task.report(
                    0,
                    None,
                    Some(&tr!("连接数据库并查询", "Connecting and running the query")),
                );
                let executed = sql_run::prepare(ctx, path, id)
                    .and_then(|pending| sql_run::execute_pending(ctx, &pending, config, &fields));
                drop(task);
                match executed {
                    Ok(execution) => {
                        let result = execution.message.clone();
                        self.pending = None;
                        let _ = host::post_view_message(
                            "sql-params",
                            &json!({"op": "success", "message": result}).to_string(),
                        );
                        self.show_sql_result(&execution)?;
                    }
                    Err(error) => {
                        let _ = host::post_view_message(
                            "sql-params",
                            &json!({"op": "error", "message": error.to_string()}).to_string(),
                        );
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 表单当前的参数对应的 SQL。插件闲置后会被回收，内存里的请求没了就重新准备。
    fn preview_sql(&mut self, ctx: &Invocation, message: &Value) -> Result<String, Error> {
        let field = |name: &str| message[name].as_str().unwrap_or("");
        let (path, id) = (field("path"), field("statementId"));
        let pending = match self.pending.take() {
            Some(pending) if pending.is_for(path, id) => pending,
            _ => sql_run::prepare(ctx, path, id)?,
        };
        let sql = sql_run::preview_form(&pending, field("config"), &message["params"]);
        self.pending = Some(pending);
        sql
    }

    /// 处理结果对话框消息，并支持重新发送结果或复制 SQL。
    pub fn handle_results(&mut self, event: ViewEvent) -> Result<(), Error> {
        if event.closed() {
            self.last_result = None;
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
                if let Some(result) = self.last_result.as_ref() {
                    post("sql-results", result);
                }
            }
            "copy-sql" => {
                if let Some(sql) = message["sql"].as_str() {
                    // 剪贴板权限是可选的：没给时要告诉用户没复制成。
                    let reply = match host::copy_to_clipboard(sql) {
                        Ok(()) => json!({"op": "copied"}),
                        Err(error) => json!({"op": "error", "message": error.to_string()}),
                    };
                    let _ = host::post_view_message("sql-results", &reply.to_string());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// 打开结果表格并缓存数据，确保网页初始化较慢时仍能收到结果。
    fn show_sql_result(&mut self, execution: &sql_run::SqlExecution) -> Result<(), Error> {
        self.last_result = Some(execution.payload.clone());
        host::reveal_view("sql-results")?;
        post("sql-results", &execution.payload);
        Ok(())
    }
}
