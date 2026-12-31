//! MyBatisX for OpenIDEA：Mapper/XML 导航、补全、诊断、代码生成与格式化。
use crate::codegen::settings::GenSettings;
use crate::features::diagnostics;
use crate::features::file_icons;
use crate::features::index;
use crate::features::language;
use crate::features::rename;
use crate::features::search;

#[macro_use]
mod i18n;
mod codegen;
mod config;
mod features;
mod mapper_list;
mod project;
mod sql;
mod syntax;
mod view;

use openidea_plugin::views::Views;
use openidea_plugin::{
    Error, Invocation, NotificationAction, NotificationLevel, Plugin, Project, TextEdit, host,
    register_plugin,
};
use serde_json::{Value, json};

use crate::sql::{format, preview as sql_preview, run as sql_run};
use crate::syntax::{java, text, xml};

#[derive(Default)]
struct MybatisX {
    view: view::PanelView,
    pending_sql: Option<sql_run::PendingSqlRun>,
    last_sql_result: Option<Value>,
}

impl Plugin for MybatisX {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        host::log(
            openidea_plugin::LogLevel::Info,
            &tr!("MyBatisX 已激活", "MyBatisX is active"),
        );
        let _ = host::schedule(file_icons::TIMER, file_icons::DELAY_MS);
        Ok(())
    }

    fn handle_events(&mut self, events: &[openidea_plugin::Event], _ctx: &Invocation) {
        let due = |e: &openidea_plugin::Event| matches!(e, openidea_plugin::Event::Timer(id) if id == file_icons::TIMER);
        if events.iter().any(due) {
            file_icons::show_all();
        }
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let done = self.command(id, ctx, arg);
        // 宿主不显示命令返回的文字，也不显示 `Denied`，要自己通知。
        match &done {
            Ok(Some(text)) => host::notify(NotificationLevel::Info, "MyBatisX", text),
            Err(Error::Denied(reason)) => explain_refusal(reason),
            _ => {}
        }
        done.map(|_| None)
    }
}

/// 可选权限在安装时默认都没勾上：说清楚缺哪一项、用来做什么，点一下就能去允许。
fn explain_refusal(reason: &str) {
    let action = match reason {
        "project.write" => tr!("写入文件", "Writing files"),
        "database.schema" => tr!("读取数据源和表结构", "Reading data sources and tables"),
        "clipboard" => tr!("复制到剪贴板", "Copying to the clipboard"),
        "clipboard.read" => tr!("读取剪贴板", "Reading the clipboard"),
        // 用户刚在 OpenIDEA 的询问里拒绝。
        _ if reason.starts_with("clipboard.read (") => return,
        // 不是权限名，是一句话，比如哪个文件只读。
        _ if reason.contains(' ') => {
            return host::notify(NotificationLevel::Warning, "MyBatisX", reason);
        }
        _ => tr!("这个命令", "This command"),
    };
    let text = tr!(
        "{action}需要 {reason} 权限，还没有允许",
        "{action} needs the {reason} permission, which is not allowed yet"
    );
    let allow =
        NotificationAction::new(tr!("打开权限设置", "Open Permissions"), "open-permissions");
    let _ = host::notify_with_actions(NotificationLevel::Warning, "MyBatisX", &text, &[allow]);
}

impl MybatisX {
    /// 执行命令。返回的文字会通知用户；结果在编辑器、面板或弹窗里看得到的不返回文字。
    fn command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "refresh" => view::refresh_panel(ctx).map(|()| None),
            "open-counterpart" => counterpart(ctx).map(|_| None),
            "generate-mapper-xml" => generate_xml(ctx).map(|_| None),
            "generate-statement" => {
                crate::codegen::statement::generate_statement_command(ctx).map(|_| None)
            }
            "generate-param" => crate::codegen::statement::generate_param_command(ctx).map(Some),
            "generate-code" => generate_code(ctx, arg).map(|_| None),
            "format-sql" => format_current(ctx).map(Some),
            "open-source" => open_source(ctx, arg).map(|_| None),
            "convert-clipboard-log" => view::show_clipboard_log().map(|()| None),
            "preview-statement" => sql_preview::preview_at_caret(ctx).map(|()| None),
            "wrap-cdata" => wrap_cdata(ctx).map(|_| None),
            "to-lower-camel" => convert_selection_case(ctx, false).map(Some),
            "to-upper-camel" => convert_selection_case(ctx, true).map(Some),
            "open-permissions" => host::open_permissions().map(|()| None),
            "run-sql-statement" => {
                // 要读项目里的各个数据源配置；大项目或磁盘慢时会超过普通命令的 5 秒。
                let task = host::begin_task(&tr!("准备运行 SQL", "Preparing to run SQL"), false);
                let pending = sql_run::start_at_caret(ctx, arg)?;
                drop(task);
                let payload = sql_run::dialog_payload(&pending);
                self.pending_sql = Some(pending);
                host::reveal_view("sql-params")?;
                let _ = host::post_view_message("sql-params", &payload.to_string());
                Ok(None)
            }
            _ => Err(Error::NotFound(id.into())),
        }
    }
}

impl Views for MybatisX {
    fn render(
        &mut self,
        view: &str,
        viewport: Option<openidea_plugin::views::Viewport>,
        ctx: &Invocation,
    ) -> Result<openidea_plugin::views::View, Error> {
        self.view.render(view, viewport, ctx)
    }

    fn handle(
        &mut self,
        view: &str,
        event: openidea_plugin::views::ViewEvent,
        ctx: &Invocation,
    ) -> Result<(), Error> {
        if view == "sql-params" {
            return self.handle_sql_params(event, ctx);
        }
        if view == "sql-results" {
            return self.handle_sql_results(event);
        }
        self.view.handle(view, event, ctx)
    }
}

impl MybatisX {
    /// 处理 SQL 参数网页表单，并在提交后继续执行挂起的查询。
    fn handle_sql_params(
        &mut self,
        event: openidea_plugin::views::ViewEvent,
        ctx: &Invocation,
    ) -> Result<(), Error> {
        if event.closed() {
            self.pending_sql = None;
            return Ok(());
        }
        let openidea_plugin::views::ViewEvent::Message(raw) = event else {
            return Ok(());
        };
        let Ok(message) = serde_json::from_str::<Value>(&raw) else {
            return Ok(());
        };
        match message["op"].as_str().unwrap_or("") {
            "ready" => {
                if let Some(pending) = self.pending_sql.as_ref() {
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
                        self.pending_sql = None;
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
        let pending = match self.pending_sql.take() {
            Some(pending) if pending.is_for(path, id) => pending,
            _ => sql_run::prepare(ctx, path, id)?,
        };
        let sql = sql_run::preview_form(&pending, field("config"), &message["params"]);
        self.pending_sql = Some(pending);
        sql
    }

    /// 处理结果对话框消息，并支持重新发送结果或复制 SQL。
    fn handle_sql_results(
        &mut self,
        event: openidea_plugin::views::ViewEvent,
    ) -> Result<(), Error> {
        if event.closed() {
            self.last_sql_result = None;
            return Ok(());
        }
        let openidea_plugin::views::ViewEvent::Message(raw) = event else {
            return Ok(());
        };
        let Ok(message) = serde_json::from_str::<Value>(&raw) else {
            return Ok(());
        };
        match message["op"].as_str().unwrap_or("") {
            "ready" => {
                if let Some(result) = self.last_sql_result.as_ref() {
                    view::post("sql-results", result);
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
        self.last_sql_result = Some(execution.payload.clone());
        host::reveal_view("sql-results")?;
        view::post("sql-results", &execution.payload);
        Ok(())
    }
}

impl openidea_plugin::indexing::DocumentIndexer for MybatisX {
    fn index(
        &mut self,
        doc: &openidea_plugin::indexing::Document,
    ) -> openidea_plugin::indexing::Edges {
        let mut indexer = index::MybatisIndexer;
        indexer.index(doc)
    }
}

impl openidea_plugin::providers::Providers for MybatisX {
    fn definition(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
    ) -> Vec<openidea_plugin::Location> {
        let mut provider = crate::features::provider::FeatureProvider;
        provider.definition(doc, at)
    }

    fn completion(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
        trigger: Option<&str>,
    ) -> Vec<openidea_plugin::providers::CompletionItem> {
        let mut provider = crate::features::provider::FeatureProvider;
        provider.completion(doc, at, trigger)
    }

    fn code_actions(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        selection: openidea_plugin::Range,
    ) -> Vec<openidea_plugin::providers::CodeAction> {
        let mut provider = crate::features::provider::FeatureProvider;
        provider.code_actions(doc, selection)
    }

    fn resolve_code_action(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        action: openidea_plugin::providers::CodeAction,
    ) -> Result<openidea_plugin::providers::CodeAction, Error> {
        let mut provider = crate::features::provider::FeatureProvider;
        let resolved = provider.resolve_code_action(doc, action.clone());
        if let Err(Error::Denied(reason)) = &resolved {
            explain_refusal(reason);
            // 返回错误的话，宿主还会在光标旁再显示一遍英文原文。
            return Ok(action);
        }
        resolved
    }

    fn completion_list(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
        trigger: Option<&str>,
    ) -> openidea_plugin::providers::CompletionList {
        let mut provider = crate::features::provider::FeatureProvider;
        provider.completion_list(doc, at, trigger)
    }
}

impl openidea_plugin::diagnostics::DiagnosticsProvider for MybatisX {
    fn diagnostics(
        &mut self,
        doc: &openidea_plugin::diagnostics::Document,
    ) -> Vec<openidea_plugin::Diagnostic> {
        let mut provider = diagnostics::MybatisDiagnostics;
        provider.diagnostics(doc)
    }
}

impl openidea_plugin::language_features::LanguageFeatures for MybatisX {
    fn format(
        &mut self,
        doc: &openidea_plugin::language_features::Document,
        range: Option<openidea_plugin::Range>,
        options: openidea_plugin::language_features::FormatOptions,
    ) -> Result<Vec<TextEdit>, Error> {
        let mut language = language::MybatisLanguage;
        language.format(doc, range, options)
    }

    fn gutter_actions(
        &mut self,
        doc: &openidea_plugin::language_features::Document,
    ) -> Vec<openidea_plugin::language_features::GutterAction> {
        crate::features::actions::xml_gutter_actions(doc)
    }

    fn document_symbols(
        &mut self,
        doc: &openidea_plugin::language_features::Document,
    ) -> Vec<openidea_plugin::language_features::DocumentSymbol> {
        let mut language = language::MybatisLanguage;
        language.document_symbols(doc)
    }
}

impl openidea_plugin::search::SearchProvider for MybatisX {
    fn search(
        &mut self,
        category: &str,
        query: &str,
        limit: u32,
        ctx: &Invocation,
    ) -> Result<openidea_plugin::search::SearchPage, Error> {
        let mut search = search::MybatisSearch;
        search.search(category, query, limit, ctx)
    }
}

impl openidea_plugin::providers::RenameProvider for MybatisX {
    fn prepare_rename(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
    ) -> Option<openidea_plugin::providers::PrepareRename> {
        let mut provider = rename::MybatisRename;
        provider.prepare_rename(doc, at)
    }

    fn rename(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
        new_name: &str,
    ) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        let mut provider = rename::MybatisRename;
        provider.rename(doc, at, new_name)
    }
}

fn counterpart(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx.editor().ok_or_else(|| {
        Error::Invalid(tr!(
            "请先打开 Mapper 接口或 XML",
            "Open a mapper interface or XML first"
        ))
    })?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let doc = editor.document()?;
    if editor.language() == "xml" {
        let xml = xml::parse_mapper(&doc.text)
            .ok_or_else(|| Error::Invalid(tr!("不是 Mapper XML", "Not a mapper XML")))?;
        let namespace = xml
            .namespace
            .as_deref()
            .ok_or_else(|| Error::Invalid(tr!("缺少 namespace", "The namespace is missing")))?;
        let (path, text) = crate::project::java_files::find_java_by_namespace(&project, namespace)
            .ok_or_else(|| {
                Error::Invalid(tr!(
                    "找不到接口 {namespace}",
                    "The interface {namespace} was not found"
                ))
            })?;
        let java = java::parse_java(&text).ok_or_else(|| {
            Error::Invalid(tr!("无法解析接口", "The interface could not be parsed"))
        })?;
        let byte = editor
            .selections()?
            .first()
            .and_then(|selection| text::byte_at(&doc.text, selection.start));
        // 光标在具体语句内时跳到对应方法，否则退回接口声明；否则所有语句都只跳到接口首行。
        let range = byte
            .and_then(|byte| method_for_xml_position(&java, &xml, byte))
            .map(|method| text::range(&text, method.name_start, method.name_end))
            .unwrap_or_else(|| text::range(&text, java.name_start, java.name_end));
        host::open_location(&path, range.start.line, range.start.character)?;
        Ok(path)
    } else {
        let java = java::parse_java(&doc.text).ok_or_else(|| {
            Error::Invalid(tr!(
                "当前文件不是 Java 类型",
                "This file is not a Java type"
            ))
        })?;
        if !java.is_mapper() {
            return Err(Error::Invalid(tr!(
                "当前文件不是 Mapper 接口",
                "This file is not a mapper interface"
            )));
        }
        let method = editor
            .selections()?
            .first()
            .and_then(|selection| text::byte_at(&doc.text, selection.start))
            .and_then(|byte| method_name_at(&java, byte));
        // 语句可能在同一个 namespace 的另一个文件里。
        let files = crate::project::xml_files::find_xmls(&project, &java.fqn);
        let statement = method.and_then(|name| {
            let (file, node) = files.with_id(xml::RefKind::Statement, name).next()?;
            Some((
                file,
                node.attr("id").map_or(node.start, |id| id.value_start),
            ))
        });
        let (file, byte) = statement
            .or_else(|| files.files.first().map(|file| (file, 0)))
            .ok_or_else(|| {
                Error::Invalid(tr!(
                    "没有找到对应的 Mapper XML",
                    "No matching mapper XML was found"
                ))
            })?;
        let at = text::range(&file.text, byte, byte).start;
        host::open_location(&file.path, at.line, at.character)?;
        Ok(file.path.clone())
    }
}

fn method_for_xml_position<'a>(
    java: &'a java::JavaType,
    xml: &xml::MapperXml,
    byte: usize,
) -> Option<&'a java::Method> {
    let statement = xml
        .statements
        .iter()
        .find(|statement| statement.start <= byte && byte < statement.end)?;
    let id = statement.attr_value("id")?;
    java.methods.iter().find(|method| method.name == id)
}

fn method_name_at(java: &java::JavaType, byte: usize) -> Option<&str> {
    java.methods
        .iter()
        .find(|method| byte >= method.name_start && byte < method.name_end)
        .map(|method| method.name.as_str())
}

fn generate_xml(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx.editor().ok_or_else(|| {
        Error::Invalid(tr!("请先打开 Mapper 接口", "Open a mapper interface first"))
    })?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let doc = editor.document()?;
    let java = java::parse_java(&doc.text).ok_or_else(|| {
        Error::Invalid(tr!(
            "当前文件不是 Java 类型",
            "This file is not a Java type"
        ))
    })?;
    if !java.is_mapper() {
        return Err(Error::Invalid(tr!(
            "当前文件不是 Mapper 接口",
            "This file is not a mapper interface"
        )));
    }
    let path = crate::codegen::statement::ensure_mapper_xml(&project, &editor.path(), &java)?;
    host::open_location(&path, 0, 0)?;
    Ok(tr!("已生成 {path}", "Generated {path}"))
}

fn format_current(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid(tr!("请先打开编辑器", "Open an editor first")))?;
    let doc = editor.document()?;
    if editor.language() == "sql" {
        let formatted = format::format_sql(&doc.text);
        let range = text::range(&doc.text, 0, doc.text.len());
        editor.apply_edits(
            doc.version,
            &[TextEdit {
                range,
                text: formatted,
            }],
        )?;
        return Ok(tr!("已格式化 SQL", "SQL formatted"));
    }
    let edits = language::format_mapper(&doc.text);
    if edits.is_empty() {
        return Ok(tr!("无需格式化", "Nothing to format"));
    }
    editor.apply_edits(doc.version, &edits)?;
    Ok(tr!(
        "已格式化 {} 条语句",
        "Formatted {} statements",
        edits.len()
    ))
}

/// 用 `<![CDATA[...]]>` 包裹当前选中的 SQL 片段（一次可撤销编辑）。
fn wrap_cdata(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid(tr!("请先打开编辑器", "Open an editor first")))?;
    let doc = editor.document()?;
    let selection = editor.selections()?.first().cloned().ok_or_else(|| {
        Error::Invalid(tr!("请先选中要包裹的文本", "Select the text to wrap first"))
    })?;
    let (Some(start), Some(end)) = (
        text::byte_at(&doc.text, selection.start),
        text::byte_at(&doc.text, selection.end),
    ) else {
        return Err(Error::Invalid(tr!(
            "选区无法定位",
            "The selection could not be located"
        )));
    };
    if start == end {
        return Err(Error::Invalid(tr!(
            "请先选中要包裹的文本",
            "Select the text to wrap first"
        )));
    }
    let selected = &doc.text[start..end];
    if selected.contains("]]>") {
        return Err(Error::Invalid(tr!(
            "选中的文本包含 ]]>，CDATA 无法安全包裹",
            "The selection contains ]]> and cannot be wrapped as CDATA"
        )));
    }
    let trimmed = selected.trim();
    if trimmed.starts_with("<![CDATA[") && trimmed.ends_with("]]>") {
        return Err(Error::Invalid(tr!(
            "选中的文本已经是 CDATA 片段",
            "The selection is already a CDATA section"
        )));
    }
    editor.apply_edits(
        doc.version,
        &[TextEdit {
            range: text::range(&doc.text, start, end),
            text: format!("<![CDATA[{selected}]]>"),
        }],
    )?;
    Ok(tr!("已包裹为 CDATA", "Wrapped as CDATA"))
}

/// 把选中的列名/字段名转换为小驼峰或大驼峰并复制到剪贴板。
fn convert_selection_case(ctx: &Invocation, upper_first: bool) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid(tr!("请先打开编辑器", "Open an editor first")))?;
    let doc = editor.document()?;
    let selection = editor.selections()?.first().cloned().ok_or_else(|| {
        Error::Invalid(tr!(
            "请先选中要转换的文本",
            "Select the text to convert first"
        ))
    })?;
    let (Some(start), Some(end)) = (
        text::byte_at(&doc.text, selection.start),
        text::byte_at(&doc.text, selection.end),
    ) else {
        return Err(Error::Invalid(tr!(
            "选区无法定位",
            "The selection could not be located"
        )));
    };
    let selected = doc.text[start..end].trim();
    if selected.is_empty() {
        return Err(Error::Invalid(tr!(
            "请先选中要转换的文本",
            "Select the text to convert first"
        )));
    }
    let converted = crate::syntax::text::to_camel_case(selected, upper_first);
    host::copy_to_clipboard(&converted)?;
    Ok(tr!("已复制：{converted}", "Copied: {converted}"))
}

fn open_source(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let Some(arg) = arg else {
        return counterpart(ctx);
    };
    let (namespace, id) = arg.split_once('#').ok_or_else(|| {
        Error::Invalid(tr!(
            "参数格式应为 namespace#id",
            "The argument must look like namespace#id"
        ))
    })?;
    let (path, text) = crate::project::java_files::find_java_by_namespace(&project, namespace)
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "找不到接口 {namespace}",
                "The interface {namespace} was not found"
            ))
        })?;
    let java = java::parse_java(&text)
        .ok_or_else(|| Error::Invalid(tr!("无法解析接口", "The interface could not be parsed")))?;
    let method = java.methods.iter().find(|m| m.name == id);
    let range = method.map(|m| text::range(&text, m.name_start, m.name_end));
    let position = range.map(|r| r.start).unwrap_or_default();
    host::open_location(&path, position.line, position.character)?;
    Ok(path)
}

fn generate_code(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    // 要连数据库读表结构，远程的库可能超过普通命令的 5 秒。
    let _task = host::begin_task(
        &tr!("从数据库生成代码", "Generating code from the database"),
        false,
    );
    let settings = GenSettings::load();
    let (source_id, schema) = choose_source(&project)?;
    let table = match arg {
        Some(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => choose_table(&project, &source_id, &schema)?,
    };
    let table = crate::codegen::table::Table::read(&project, &source_id, &schema, &table)?;
    let files = crate::codegen::bundle::generate_from_table(&project, &table, &settings)?;
    host::notify(
        NotificationLevel::Info,
        &tr!("MyBatisX 代码生成", "MyBatisX code generation"),
        &tr!("已生成 {} 个文件", "Generated {} files", files.len()),
    );
    Ok(files.join("\n"))
}

fn choose_table(project: &Project, source_id: &str, schema: &str) -> Result<String, Error> {
    let tables = project.database_tables(source_id, schema)?;
    let items: Vec<openidea_plugin::PickItem> = tables
        .iter()
        .map(|t| {
            let mut item = openidea_plugin::PickItem::new(&t.name, &t.name);
            if let Some(comment) = &t.comment {
                item = item.description(comment);
            }
            item
        })
        .collect();
    host::pick(
        &tr!("选择要生成的表", "Choose the table to generate from"),
        &items,
    )?
    .ok_or(Error::Cancelled)
}

fn choose_source(project: &Project) -> Result<(String, String), Error> {
    // 没有权限时要说缺权限，不能说没连接数据源。
    let sources = project.connected_data_sources()?;
    if sources.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有已连接的数据源，请先在 Database 工具窗口连接",
            "No data source is connected. Connect one in the Database tool window first"
        )));
    }
    let source = if sources.len() == 1 {
        sources[0].clone()
    } else {
        let items: Vec<_> = sources
            .iter()
            .map(|s| openidea_plugin::PickItem::new(&s.source_id, &s.name).description(&s.driver))
            .collect();
        let id = host::pick(&tr!("选择数据源", "Choose a data source"), &items)?
            .ok_or(Error::Cancelled)?;
        sources
            .into_iter()
            .find(|s| s.source_id == id)
            .ok_or(Error::Cancelled)?
    };
    let schemas = project.database_schemas(&source.source_id)?;
    let schema = if schemas.len() == 1 {
        schemas[0].clone()
    } else {
        let items: Vec<_> = schemas
            .iter()
            .map(|s| openidea_plugin::PickItem::new(s, s))
            .collect();
        host::pick(&tr!("选择 schema", "Choose a schema"), &items)?.ok_or(Error::Cancelled)?
    };
    Ok((source.source_id, schema))
}

register_plugin!(
    MybatisX,
    providers,
    completion_list,
    views,
    indexing,
    diagnostics,
    language_features,
    search,
    rename
);

#[cfg(test)]
mod counterpart_tests {
    use super::*;

    /// 闲置回收后内存里没有待运行的请求，提交仍要有结果或明确的错误，不能没反应。
    #[test]
    fn a_submit_after_the_plugin_was_reclaimed_still_answers() {
        use openidea_plugin::mock::MockHost;
        use openidea_plugin::views::{ViewEvent, Views};
        let mock = MockHost::install();
        mock.add_file(
            "/project/M.xml",
            "<mapper namespace=\"a.M\"><select id=\"q\">select 1</select></mapper>",
        );
        let submit = |id: &str| {
            let message = json!({"op": "submit", "path": "/project/M.xml", "statementId": id, "config": "", "params": {}});
            let event = ViewEvent::Message(message.to_string());
            MybatisX::default()
                .handle("sql-params", event, &mock.invocation())
                .unwrap();
            let messages = mock.view_messages();
            let last: Value = serde_json::from_str(&messages.last().unwrap().1).unwrap();
            (
                last["op"].clone(),
                last["message"].as_str().unwrap().to_owned(),
            )
        };
        let (op, message) = submit("nope");
        assert_eq!(op, "error");
        assert!(message.contains("找不到 SQL 语句：nope"));
        assert!(submit("q").1.contains("数据源配置"));

        // 边填边看的预览也一样。
        mock.add_file(
            "/project/src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n",
        );
        let message = json!({"op": "preview", "path": "/project/M.xml", "statementId": "q", "config": "", "params": {}});
        MybatisX::default()
            .handle(
                "sql-params",
                ViewEvent::Message(message.to_string()),
                &mock.invocation(),
            )
            .unwrap();
        let last: Value = serde_json::from_str(&mock.view_messages().last().unwrap().1).unwrap();
        assert_eq!(last, json!({"op": "preview", "sql": "select 1"}));
    }

    #[test]
    fn the_caret_picks_the_mapper_method() {
        let source =
            "package com.example;\n@Mapper public interface AreaMapper { void selectProvince(); }";
        let java = java::parse_java(source).unwrap();
        let byte = source.find("selectProvince").unwrap() + 2;
        assert_eq!(method_name_at(&java, byte), Some("selectProvince"));
        assert_eq!(method_name_at(&java, 0), None);
    }

    #[test]
    fn xml_statement_finds_java_method() {
        let source = "package com.example;\n@Mapper public interface AreaMapper {\n    void selectProvince();\n}";
        let xml = "<mapper namespace=\"com.example.AreaMapper\">\n<select id=\"selectProvince\">SELECT 1</select>\n</mapper>";
        let java = java::parse_java(source).unwrap();
        let mapper = xml::parse_mapper(xml).unwrap();
        let byte = xml.find("selectProvince").unwrap() + 2;
        let method = method_for_xml_position(&java, &mapper, byte).unwrap();
        assert_eq!(method.name, "selectProvince");
        assert!(method_for_xml_position(&java, &mapper, xml.find("<mapper").unwrap()).is_none());
    }
}

#[cfg(test)]
mod regression_tests;
