//! MyBatisX for OpenIDEA：Mapper/XML 导航、补全、诊断、代码生成与格式化。
mod codegen;
mod diagnostics;
mod features;
mod format;
mod index;
mod injection;
mod java;
mod language;
mod naming;
mod project;
mod rename;
mod search;
mod text;
mod view;
mod xml;

use openidea_plugin::views::Views;
use openidea_plugin::{
    Error, Invocation, NotificationLevel, Plugin, Project, TextEdit, host, register_plugin,
};

use crate::codegen::GenSettings;

#[derive(Default)]
struct MybatisX {
    view: view::MapperView,
}

impl Plugin for MybatisX {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        host::log(openidea_plugin::LogLevel::Info, "MyBatisX 已激活");
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "refresh" => {
                host::refresh_view("mybatis");
                Ok(Some("已刷新 MyBatisX".into()))
            }
            "open-counterpart" => counterpart(ctx).map(Some),
            "generate-mapper-xml" => generate_xml(ctx).map(Some),
            "generate-statement" => codegen::generate_statement_command(ctx).map(Some),
            "generate-param" => codegen::generate_param_command(ctx).map(Some),
            "generate-crud" => codegen::generate_crud_command(ctx).map(Some),
            "generate-code" => generate_code(ctx, arg).map(Some),
            "format-sql" => format_current(ctx).map(Some),
            "open-source" => open_source(ctx, arg).map(Some),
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
        self.view.handle(view, event, ctx)
    }
}

impl openidea_plugin::details::Details for MybatisX {
    fn detail(
        &mut self,
        view: &str,
        key: &str,
        ctx: &Invocation,
    ) -> Result<Vec<openidea_plugin::details::Tab>, Error> {
        self.view.detail(view, key, ctx)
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
        let mut provider = features::FeatureProvider;
        provider.definition(doc, at)
    }

    fn completion(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: openidea_plugin::Position,
        trigger: Option<&str>,
    ) -> Vec<openidea_plugin::providers::CompletionItem> {
        let mut provider = features::FeatureProvider;
        provider.completion(doc, at, trigger)
    }

    fn code_actions(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        selection: openidea_plugin::Range,
    ) -> Vec<openidea_plugin::providers::CodeAction> {
        let mut provider = features::FeatureProvider;
        provider.code_actions(doc, selection)
    }

    fn resolve_code_action(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        action: openidea_plugin::providers::CodeAction,
    ) -> Result<openidea_plugin::providers::CodeAction, Error> {
        let mut provider = features::FeatureProvider;
        provider.resolve_code_action(doc, action)
    }

    fn line_markers(
        &mut self,
        doc: &openidea_plugin::providers::Document,
    ) -> Vec<openidea_plugin::providers::LineMarker> {
        let mut provider = features::FeatureProvider;
        provider.line_markers(doc)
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

impl openidea_plugin::language_features::Injections for MybatisX {
    fn injections(
        &mut self,
        doc: &openidea_plugin::language_features::Document,
    ) -> Vec<openidea_plugin::language_features::Injection> {
        let mut provider = injection::MybatisInjections;
        provider.injections(doc)
    }
}

fn counterpart(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper 接口或 XML".into()))?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let doc = editor.document()?;
    if editor.language() == "xml" {
        let xml =
            xml::parse_mapper(&doc.text).ok_or_else(|| Error::Invalid("不是 Mapper XML".into()))?;
        let namespace = xml
            .namespace
            .ok_or_else(|| Error::Invalid("缺少 namespace".into()))?;
        let (path, text) = project::find_java_by_namespace(&project, &namespace)
            .ok_or_else(|| Error::Invalid(format!("找不到接口 {namespace}")))?;
        let java = java::parse_java(&text).ok_or_else(|| Error::Invalid("无法解析接口".into()))?;
        let offset = java.name_start;
        let range = text::range(&text, offset, java.name_end);
        host::open_location(&path, range.start.line, range.start.character)?;
        Ok(path)
    } else {
        let java = java::parse_java(&doc.text)
            .ok_or_else(|| Error::Invalid("当前文件不是 Java 类型".into()))?;
        if !java.is_mapper() {
            return Err(Error::Invalid("当前文件不是 Mapper 接口".into()));
        }
        let (path, _) = project::find_xml(&project, &java);
        let path = path.ok_or_else(|| Error::Invalid("没有找到对应的 Mapper XML".into()))?;
        let xml_text = project.read_file(&path)?;
        let position = editor
            .selections()?
            .first()
            .and_then(|selection| text::byte_at(&doc.text, selection.start));
        let target = position.and_then(|byte| statement_id_at(&java, &xml_text, byte));
        let line = target.map_or(0, |byte| text::range(&xml_text, byte, byte).start.line);
        let column = target.map_or(0, |byte| text::range(&xml_text, byte, byte).start.character);
        host::open_location(&path, line, column)?;
        Ok(path)
    }
}

fn statement_id_at(java: &java::JavaType, xml_text: &str, byte: usize) -> Option<usize> {
    let method = java
        .methods
        .iter()
        .find(|method| byte >= method.name_start && byte < method.name_end)?;
    xml::parse_mapper(xml_text)?
        .statement(&method.name)?
        .attr("id")
        .map(|id| id.value_start)
}

#[cfg(test)]
mod counterpart_tests {
    use super::*;

    #[test]
    fn mapper_method_targets_matching_xml_id() {
        let source =
            "package com.example;\n@Mapper public interface AreaMapper { void selectProvince(); }";
        let xml = "<mapper namespace=\"com.example.AreaMapper\">\n<select id=\"selectProvince\">SELECT 1</select>\n</mapper>";
        let java = java::parse_java(source).unwrap();
        let byte = source.find("selectProvince").unwrap() + 2;
        let target = statement_id_at(&java, xml, byte).unwrap();
        assert_eq!(
            &xml[target..target + "selectProvince".len()],
            "selectProvince"
        );
        assert!(statement_id_at(&java, xml, 0).is_none());
    }
}

fn generate_xml(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper 接口".into()))?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let doc = editor.document()?;
    let java = java::parse_java(&doc.text)
        .ok_or_else(|| Error::Invalid("当前文件不是 Java 类型".into()))?;
    let path = codegen::ensure_mapper_xml(&project, &editor.path(), &java)?;
    host::open_location(&path, 0, 0)?;
    Ok(format!("已生成 {path}"))
}

fn format_current(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开编辑器".into()))?;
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
        return Ok("已格式化 SQL".into());
    }
    let edits = language::format_mapper(&doc.text);
    if edits.is_empty() {
        return Ok("无需格式化".into());
    }
    editor.apply_edits(doc.version, &edits)?;
    Ok(format!("已格式化 {} 条语句", edits.len()))
}

fn open_source(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let Some(arg) = arg else {
        return counterpart(ctx);
    };
    let (namespace, id) = arg
        .split_once('#')
        .ok_or_else(|| Error::Invalid("参数格式应为 namespace#id".into()))?;
    let (path, text) = project::find_java_by_namespace(&project, namespace)
        .ok_or_else(|| Error::Invalid(format!("找不到接口 {namespace}")))?;
    let java = java::parse_java(&text).ok_or_else(|| Error::Invalid("无法解析接口".into()))?;
    let method = java.methods.iter().find(|m| m.name == id);
    let range = method.map(|m| text::range(&text, m.name_start, m.name_end));
    let position = range.map(|r| r.start).unwrap_or_default();
    host::open_location(&path, position.line, position.character)?;
    Ok(path)
}

fn generate_code(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let settings = GenSettings::load();
    let table = match arg {
        Some(v) if !v.trim().is_empty() => v.trim().to_owned(),
        _ => choose_table(&project)?,
    };
    let (source_id, schema) = choose_source(&project)?;
    let schema_info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
        source_id,
        catalog: None,
        schema,
        table: table.clone(),
    })?;
    let files = codegen::generate_from_table(&project, &table, &schema_info.columns, &settings)?;
    host::notify(
        NotificationLevel::Info,
        "MyBatisX 代码生成",
        &format!("已生成 {} 个文件", files.len()),
    );
    Ok(files.join("\n"))
}

fn choose_table(project: &Project) -> Result<String, Error> {
    let (source_id, schema) = choose_source(project)?;
    let tables = project.database_tables(&source_id, &schema)?;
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
    host::pick("选择要生成的表", &items)?.ok_or(Error::Cancelled)
}

fn choose_source(project: &Project) -> Result<(String, String), Error> {
    let sources = project.connected_data_sources()?;
    if sources.is_empty() {
        return Err(Error::Invalid(
            "没有已连接的数据源，请先在 Database 工具窗口连接".into(),
        ));
    }
    let source = if sources.len() == 1 {
        sources[0].clone()
    } else {
        let items: Vec<_> = sources
            .iter()
            .map(|s| openidea_plugin::PickItem::new(&s.source_id, &s.name).description(&s.driver))
            .collect();
        let id = host::pick("选择数据源", &items)?.ok_or(Error::Cancelled)?;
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
        host::pick("选择 schema", &items)?.ok_or(Error::Cancelled)?
    };
    Ok((source.source_id, schema))
}

register_plugin!(
    MybatisX,
    providers,
    views,
    details,
    indexing,
    diagnostics,
    language_features,
    search,
    rename,
    injections
);
