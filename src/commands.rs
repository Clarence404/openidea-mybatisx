//! 从菜单、快捷键和通知按钮运行的命令。
use crate::codegen::settings::GenSettings;
use crate::features::language;
use crate::sql::format;
use crate::syntax::java;
use crate::syntax::text;
use crate::syntax::xml;
use openidea_plugin::Error;
use openidea_plugin::Invocation;
use openidea_plugin::NotificationLevel;
use openidea_plugin::Project;
use openidea_plugin::TextEdit;
use openidea_plugin::host;

pub fn counterpart(ctx: &Invocation) -> Result<String, Error> {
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

pub fn method_for_xml_position<'a>(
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

pub fn method_name_at(java: &java::JavaType, byte: usize) -> Option<&str> {
    java.methods
        .iter()
        .find(|method| byte >= method.name_start && byte < method.name_end)
        .map(|method| method.name.as_str())
}

pub fn generate_xml(ctx: &Invocation) -> Result<String, Error> {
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

pub fn format_current(ctx: &Invocation) -> Result<String, Error> {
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
pub fn wrap_cdata(ctx: &Invocation) -> Result<String, Error> {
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
pub fn convert_selection_case(ctx: &Invocation, upper_first: bool) -> Result<String, Error> {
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

pub fn open_source(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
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

pub fn generate_code(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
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

pub fn choose_table(project: &Project, source_id: &str, schema: &str) -> Result<String, Error> {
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

pub fn choose_source(project: &Project) -> Result<(String, String), Error> {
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

#[cfg(test)]
mod counterpart_tests {
    use super::*;
    use crate::MybatisX;
    use serde_json::{Value, json};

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
