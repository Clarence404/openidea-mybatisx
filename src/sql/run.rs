//! 运行 Mapper XML 里的语句。
use crate::config::connect::{
    SourceHost, connect_config, connection_is_gone, ensure_connected, find_source, new_password,
};
use crate::config::discover::{SqlConfig, discover_configs, ensure_configs};
use crate::sql::dialect::SqlDialect;
use crate::sql::params::{
    SqlParamSpec, apply_java_types, collect_statement_params, form_parameters,
};
use crate::sql::preview::render_with_mapper_for_dialect;
use crate::sql::readonly::{ensure_readonly_query, ensure_safe_statement};
use crate::syntax::xml::{MapperXml, XmlNode, parse_mapper};
use openidea_plugin::{DatabaseQueryResult, Error, Invocation, NotificationLevel, host};
use serde_json::{Value, json};

/// 等待表单提交的 SQL 运行请求。
pub struct PendingSqlRun {
    path: String,
    source: String,
    mapper: MapperXml,
    statement: XmlNode,
    pub configs: Vec<SqlConfig>,
    pub params: Vec<SqlParamSpec>,
}

#[cfg(test)]
impl PendingSqlRun {
    pub fn types(&self) -> Vec<(&str, &str)> {
        self.params
            .iter()
            .map(|p| (p.name.as_str(), p.default_type.as_str()))
            .collect()
    }
}

pub struct SqlExecution {
    pub message: String,
    pub payload: Value,
}

impl PendingSqlRun {
    pub fn is_for(&self, path: &str, id: &str) -> bool {
        self.path == path && self.statement.attr_value("id") == Some(id)
    }
}

/// 从当前 XML 光标或行号槽参数中准备 Mapper 语句，统一交由运行配置弹窗确认后执行。
pub fn start_at_caret(ctx: &Invocation, argument: Option<&str>) -> Result<PendingSqlRun, Error> {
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
    let mapper = parse_mapper(&doc.text)
        .ok_or_else(|| Error::Invalid(tr!("不是 Mapper XML", "Not a mapper XML")))?;
    let statement = select_statement(&doc.text, &mapper, editor.selections()?, argument)?;
    let id = statement
        .attr_value("id")
        .ok_or_else(|| Error::Invalid(tr!("语句缺少 id", "The statement has no id")))?;
    prepare(ctx, &editor.path(), id)
}

/// 按文件和语句 id 准备运行请求。插件闲置几分钟就会被回收，内存里的请求随之丢失，
/// 所以弹窗提交时带上这两个值重新准备，也能用上期间对 XML 的修改。
pub fn prepare(ctx: &Invocation, path: &str, id: &str) -> Result<PendingSqlRun, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source = project.read_file(path)?;
    let mapper = parse_mapper(&source)
        .ok_or_else(|| Error::Invalid(tr!("不是 Mapper XML", "Not a mapper XML")))?;
    let statement = mapper.statement(id).cloned().ok_or_else(|| {
        Error::Invalid(tr!(
            "找不到 SQL 语句：{id}",
            "The SQL statement was not found: {id}"
        ))
    })?;
    ensure_safe_statement(&source, &mapper, &statement)?;
    let mut params = collect_statement_params(&source, &mapper, &statement);
    apply_java_types(&project, &source, &mapper, &statement, &mut params);
    let configs = discover_configs(&project)?;
    ensure_configs(&configs)?;
    Ok(PendingSqlRun {
        path: path.to_owned(),
        source,
        mapper,
        statement,
        configs,
        params,
    })
}

/// 生成参数表单初始化数据，默认选中排序后的第一个配置。
pub fn dialog_payload(pending: &PendingSqlRun) -> Value {
    // 还什么都没填：有的语句（例如 `<foreach>` 的集合是空的）渲染不了，先显示 XML 原文。
    let empty = (pending.params.iter())
        .map(|param| (param.name.clone(), json!({"value": ""})))
        .collect();
    let rendered = preview_form(pending, "", &Value::Object(empty)).ok();
    json!({
        "op": "init",
        "locale": host::locale(),
        "path": pending.path,
        "statementId": pending.statement.attr_value("id").unwrap_or("SQL"),
        "statementTag": pending.statement.tag.to_ascii_lowercase(),
        "sqlRendered": rendered.is_some(),
        "sqlPreview": rendered
            .unwrap_or_else(|| statement_sql_preview(&pending.source, &pending.statement)),
        "params": pending.params.iter().map(|param| json!({
            "name": param.name,
            "type": param.default_type.as_str(),
            "value": "",
        })).collect::<Vec<_>>(),
        "configs": pending.configs.iter().enumerate().map(|(index, config)| json!({
            "path": config.key(),
            "name": config.source.name,
            "driver": config.source.driver,
            "host": config.source.host,
            "port": config.source.port,
            "database": config.source.database,
            "default": index == 0,
        })).collect::<Vec<_>>(),
    })
}

/// 提取语句内部 SQL 文本并去除公共缩进，用于弹窗只读预览。
pub fn statement_sql_preview(source: &str, statement: &XmlNode) -> String {
    let raw = source.get(statement.start..statement.end).unwrap_or("");
    let inner = raw
        .find('>')
        .map(|open_end| &raw[open_end + 1..])
        .unwrap_or(raw);
    let inner = inner
        .rfind("</")
        .map(|close_start| &inner[..close_start])
        .unwrap_or(inner);
    let lines: Vec<&str> = inner.lines().collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    let last = lines.iter().rposition(|line| !line.trim().is_empty());
    let (Some(first), Some(last)) = (first, last) else {
        return String::new();
    };
    let slice = &lines[first..=last];
    let min_indent = slice
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    slice
        .iter()
        .map(|line| {
            if line.trim().is_empty() {
                ""
            } else {
                line.get(min_indent..).unwrap_or(line).trim_end()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 使用网页表单提交的参数和配置文件执行 SQL。
pub fn execute_pending(
    ctx: &Invocation,
    pending: &PendingSqlRun,
    config_path: &str,
    fields: &Value,
) -> Result<SqlExecution, Error> {
    ensure_safe_statement(&pending.source, &pending.mapper, &pending.statement)?;
    let config = pending
        .configs
        .iter()
        .find(|config| config.key() == config_path)
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "请选择有效的 SQL 连接配置文件",
                "Choose a valid connection configuration"
            ))
        })?;
    let dialect = SqlDialect::from_driver(&config.source.driver);
    let sql = render_form(pending, dialect, fields)?;
    ensure_readonly_query(&sql, dialect)?;
    execute_rendered(ctx, &pending.statement, &sql, config)
}

/// 弹窗里的 SQL 预览：和执行时同样渲染，但不连接数据库。
pub fn preview_form(
    pending: &PendingSqlRun,
    config_path: &str,
    fields: &Value,
) -> Result<String, Error> {
    let configs = &pending.configs;
    let config = configs.iter().find(|config| config.key() == config_path);
    let driver = config.or(configs.first()).map(|c| c.source.driver.as_str());
    render_form(
        pending,
        SqlDialect::from_driver(driver.unwrap_or("")),
        fields,
    )
}

/// 用表单的参数渲染语句。
pub fn render_form(
    pending: &PendingSqlRun,
    dialect: SqlDialect,
    fields: &Value,
) -> Result<String, Error> {
    render_with_mapper_for_dialect(
        &pending.source,
        &pending.mapper,
        &pending.statement,
        &form_parameters(&pending.params, fields)?,
        dialect,
    )
}

/// 执行已渲染的 SQL，并返回结果表格所需的数据。
pub fn execute_rendered(
    ctx: &Invocation,
    statement: &XmlNode,
    sql: &str,
    config: &SqlConfig,
) -> Result<SqlExecution, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let query = |id: &str| project.database_execute_query(id, sql, Some(100));
    let result = query_config(&project, config, query).map_err(|(title, error)| {
        host::notify(NotificationLevel::Error, &title, &error.to_string());
        error
    })?;
    host::notify(
        NotificationLevel::Info,
        &tr!("MyBatis SQL 已执行", "MyBatis SQL finished"),
        &tr!(
            "返回 {} 行，耗时 {} ms",
            "{} rows in {} ms",
            result.rows.len(),
            result.elapsed_ms
        ),
    );
    Ok(SqlExecution {
        message: tr!(
            "已执行 {}，耗时 {} ms",
            "Ran {} in {} ms",
            statement.attr_value("id").unwrap_or("SQL"),
            result.elapsed_ms
        ),
        payload: json!({
            "op": "init",
            "locale": host::locale(),
            "statementId": statement.attr_value("id").unwrap_or("SQL"),
            "config": config.key(),
            "sql": sql,
            "elapsedMs": result.elapsed_ms,
            "affected": result.affected,
            "hasMore": result.has_more,
            "columns": result.columns.iter().map(|column| json!({
                "name": column.name,
                "type": column.type_name,
            })).collect::<Vec<_>>(),
            "rows": result.rows,
        }),
    })
}

/// 根据行号槽参数或光标位置定位 Mapper 语句。
pub fn select_statement<'a>(
    source: &str,
    mapper: &'a MapperXml,
    selections: Vec<openidea_plugin::Range>,
    argument: Option<&str>,
) -> Result<&'a XmlNode, Error> {
    if let Some(id) = argument.filter(|value| !value.is_empty()) {
        return mapper.statement(id).ok_or_else(|| {
            Error::Invalid(tr!(
                "找不到 SQL 语句：{id}",
                "The SQL statement was not found: {id}"
            ))
        });
    }
    let caret = selections
        .first()
        .and_then(|selection| crate::syntax::text::byte_at(source, selection.start))
        .ok_or_else(|| Error::Invalid(tr!("无法定位光标", "The caret position is unknown")))?;
    mapper
        .statements
        .iter()
        .find(|statement| statement.start <= caret && caret < statement.end)
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "请将光标放在 SQL 语句内",
                "Put the caret inside a SQL statement"
            ))
        })
}

/// 在配置的数据源上查询；出错时带上通知的标题。
///
/// 已经连着的直接用：重新连接会打开 Database 窗口，还会关掉这个数据源开着的查询控制台。
pub fn query_config(
    host: &impl SourceHost,
    config: &SqlConfig,
    query: impl Fn(&str) -> Result<DatabaseQueryResult, Error>,
) -> Result<DatabaseQueryResult, (String, Error)> {
    let connecting = |error| {
        let title = tr!("MyBatis SQL 连接失败", "MyBatis SQL: could not connect");
        (title, error)
    };
    let querying = |error| (tr!("MyBatis SQL 执行失败", "MyBatis SQL failed"), error);
    let live = match new_password(host, config).map_err(connecting)? {
        None => host.live(&config.source).map_err(connecting)?,
        Some(_) => None,
    };
    if let Some(id) = live {
        match query(&id) {
            Err(error) if connection_is_gone(&error) => {}
            result => return result.map_err(querying),
        }
    }
    let id = connect_config(host, config).map_err(connecting)?;
    query(&id).map_err(querying)
}

/// 面板里点「执行」：只放行单条查询，写语句请用户到查询控制台自己执行。
///
/// 日志里的 SQL 可能是 UPDATE / DELETE，误点一下就会改数据。
pub fn execute_query(
    ctx: &Invocation,
    source_id: &str,
    sql: &str,
    max_rows: u32,
) -> Result<DatabaseQueryResult, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let choice = find_source(&project, source_id)?;
    ensure_readonly_query(sql, SqlDialect::from_driver(&choice.source.driver))?;
    let source_id = ensure_connected(ctx, &choice)?;
    project.database_execute_query(&source_id, sql, Some(max_rows))
}

/// 在查询控制台打开 SQL，不执行。
pub fn open_console(ctx: &Invocation, source_id: &str, sql: Option<&str>) -> Result<(), Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let choice = find_source(&project, source_id)?;
    let source_id = ensure_connected(ctx, &choice)?;
    project.database_open_console(&source_id, sql, None)
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
