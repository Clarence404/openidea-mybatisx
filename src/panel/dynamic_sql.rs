//! 「动态 SQL」页。
use crate::sql::preview as sql_preview;
use crate::sql::preview::sketch;
use crate::syntax::text::byte_at;
use crate::syntax::xml::parse_mapper;
use crate::syntax::xml::{MapperXml, XmlNode};
use openidea_plugin::{Error, Invocation};
use serde_json::{Value, json};

pub fn render_dynamic_sql(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let (source, mapper, statement) = find_statement(params, ctx)?;
    let values = params.get("params").cloned().unwrap_or_else(|| json!({}));
    let sql = sql_preview::render_with_mapper(&source, &mapper, &statement, &values)?;
    Ok(json!({"sql": sql, "kind": statement.tag}))
}

/// 请求里的 `path` 和 `id` 指的语句，连同它所在的文件。
pub fn find_statement(
    params: &Value,
    ctx: &Invocation,
) -> Result<(String, MapperXml, XmlNode), Error> {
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
    let mapper = crate::syntax::xml::parse_mapper(&source).ok_or_else(|| {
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

/// 在面板里打开光标所在的语句，先给出不用填参数的预览；预览不了时原因也显示在那里。
pub fn preview_at_caret(ctx: &Invocation) -> Result<(), Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid(tr!("请先打开 Mapper XML", "Open a mapper XML first")))?;
    if editor.language() != "xml" {
        return Err(Error::Invalid(tr!(
            "请在 Mapper XML 语句中运行此命令",
            "Run this command inside a mapper XML statement"
        )));
    }
    let doc = editor.document()?;
    let caret = editor
        .selections()?
        .first()
        .and_then(|selection| byte_at(&doc.text, selection.start))
        .ok_or_else(|| Error::Invalid(tr!("无法定位光标", "The caret position is unknown")))?;
    let mapper = parse_mapper(&doc.text)
        .ok_or_else(|| Error::Invalid(tr!("不是 Mapper XML", "Not a mapper XML")))?;
    let statement = mapper
        .statements
        .iter()
        .find(|statement| statement.start <= caret && caret < statement.end)
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "请将光标放在 SQL 语句内",
                "Put the caret inside a SQL statement"
            ))
        })?;
    let id = statement
        .attr_value("id")
        .ok_or_else(|| Error::Invalid(tr!("语句缺少 id", "The statement has no id")))?;
    let sql = sketch(&doc.text, &mapper, statement);
    crate::panel::bridge::show(json!({
        "tab": "dynamicsql",
        "path": editor.path(),
        "namespace": mapper.namespace,
        "id": id,
        "kind": statement.tag,
        "body": crate::syntax::xml::node_body(&doc.text, statement).trim(),
        "sql": sql.as_ref().ok(),
        "error": sql.as_ref().err().map(Error::to_string),
    }))
}
