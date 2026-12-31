//! MyBatisX for OpenIDEA：Mapper/XML 导航、补全、诊断、代码生成与格式化。
use crate::commands::{
    convert_selection_case, counterpart, format_current, generate_code, generate_xml, open_source,
    wrap_cdata,
};
use crate::features::diagnostics;
use crate::features::file_icons;
use crate::features::index;
use crate::features::language;
use crate::features::rename;
use crate::features::search;

#[macro_use]
mod i18n;
mod codegen;
mod commands;
mod config;
mod features;
mod panel;
mod project;
mod sql;
mod syntax;

use openidea_plugin::views::Views;
use openidea_plugin::{
    Error, Invocation, NotificationAction, NotificationLevel, Plugin, TextEdit, host,
    register_plugin,
};

#[derive(Default)]
struct MybatisX {
    view: crate::panel::bridge::PanelView,
    run_dialog: crate::panel::run_dialog::RunDialog,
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
            "refresh" => crate::panel::bridge::refresh_panel(ctx).map(|()| None),
            "open-counterpart" => counterpart(ctx).map(|_| None),
            "generate-mapper-xml" => generate_xml(ctx).map(|_| None),
            "generate-statement" => {
                crate::codegen::statement::generate_statement_command(ctx).map(|_| None)
            }
            "generate-param" => crate::codegen::statement::generate_param_command(ctx).map(Some),
            "generate-code" => generate_code(ctx, arg).map(|_| None),
            "format-sql" => format_current(ctx).map(Some),
            "open-source" => open_source(ctx, arg).map(|_| None),
            "convert-clipboard-log" => crate::panel::sql_log::show_clipboard_log().map(|()| None),
            "preview-statement" => crate::panel::dynamic_sql::preview_at_caret(ctx).map(|()| None),
            "wrap-cdata" => wrap_cdata(ctx).map(|_| None),
            "to-lower-camel" => convert_selection_case(ctx, false).map(Some),
            "to-upper-camel" => convert_selection_case(ctx, true).map(Some),
            "open-permissions" => host::open_permissions().map(|()| None),
            "run-sql-statement" => {
                self.run_dialog.open(ctx, arg)?;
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
            return self.run_dialog.handle_params(event, ctx);
        }
        if view == "sql-results" {
            return self.run_dialog.handle_results(event);
        }
        self.view.handle(view, event, ctx)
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
mod layers_tests;
#[cfg(test)]
mod regression_tests;
