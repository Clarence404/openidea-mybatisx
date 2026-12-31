//! Mapper XML SQL 执行：读取项目配置、建立插件数据源并执行当前语句。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::{
    ConnectedDataSource, DatabaseQueryResult, Error, Invocation, NotificationLevel,
    PluginDataSource, host,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::paths::relative_path;
use crate::sql_preview::{SqlDialect, render_with_mapper_for_dialect};
use crate::syntax::xml::{MapperXml, XmlNode, param_refs, parse_mapper};

#[derive(Clone, Debug)]
struct SqlConfig {
    path: String,
    /// 一个文件里有几个数据源时，主数据源之外的那些的名字。
    name: Option<String>,
    source: PluginDataSource,
    password: Option<String>,
}

impl SqlConfig {
    /// 弹窗里用来区分配置的值：主数据源就是文件路径。
    fn key(&self) -> String {
        named_label(&self.path, self.name.as_deref())
    }
}

/// `application-dev.yml · slave`：文件里的第二个及以后的数据源带上自己的名字。
fn named_label(label: &str, name: Option<&str>) -> String {
    name.map_or_else(|| label.to_owned(), |name| format!("{label} · {name}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SqlParamType {
    String,
    Number,
    Boolean,
    Array,
}

impl SqlParamType {
    fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SqlParamSpec {
    name: String,
    default_type: SqlParamType,
}

/// 等待表单提交的 SQL 运行请求。
pub struct PendingSqlRun {
    path: String,
    source: String,
    mapper: MapperXml,
    statement: XmlNode,
    configs: Vec<SqlConfig>,
    params: Vec<SqlParamSpec>,
}

#[cfg(test)]
impl PendingSqlRun {
    fn types(&self) -> Vec<(&str, &str)> {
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

/// 动态 SQL 页的初始参数：语句用到的每个参数给一个示例值，对象参数按字段展开。
pub fn sample_params(ctx: &Invocation, path: &str, id: &str) -> Result<Value, Error> {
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
    let mut params = collect_statement_params(&source, &mapper, &statement);
    apply_java_types(&project, &source, &mapper, &statement, &mut params);
    let mut root = Map::new();
    for spec in &params {
        let value = match spec.default_type {
            SqlParamType::String => json!(""),
            SqlParamType::Number => json!(0),
            SqlParamType::Boolean => json!(false),
            SqlParamType::Array => json!([sample_item(&source, &statement, &spec.name)]),
        };
        insert_parameter(&mut root, &spec.name, value)?;
    }
    Ok(Value::Object(root))
}

/// `<foreach>` 的一个元素：用到 `item.xxx` 时是对象，否则是一个值。
fn sample_item(source: &str, node: &XmlNode, collection: &str) -> Value {
    fn find<'a>(node: &'a XmlNode, collection: &str) -> Option<&'a XmlNode> {
        if node.tag == "foreach" && node.attr_value("collection").map(str::trim) == Some(collection)
        {
            return Some(node);
        }
        node.children.iter().find_map(|n| find(n, collection))
    }
    let Some(foreach) = find(node, collection) else {
        return json!(0);
    };
    let prefix = format!("{}.", foreach.attr_value("item").unwrap_or("item").trim());
    let mut fields = Map::new();
    for reference in param_refs(&source[foreach.start..foreach.end]) {
        if let Some(field) = reference.expr.trim().strip_prefix(&prefix) {
            let _ = insert_parameter(&mut fields, field, json!(""));
        }
    }
    if fields.is_empty() {
        json!(0)
    } else {
        Value::Object(fields)
    }
}

/// 按 Mapper 方法的参数类型预选：`Integer` 选数字、`Boolean` 选布尔、集合选数组。
fn apply_java_types(
    project: &openidea_plugin::Project,
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
    params: &mut [SqlParamSpec],
) {
    let method = mapper
        .namespace
        .as_deref()
        .and_then(|ns| crate::project::find_java_by_namespace(project, ns))
        .and_then(|(_, text)| crate::syntax::java::parse_java(&text))
        .and_then(|java| {
            let id = statement.attr_value("id")?;
            let method = java.methods.iter().find(|m| m.name == id)?.clone();
            Some((java, method))
        });
    let Some((java, method)) = method else {
        return;
    };
    let body = &source[statement.start..statement.end];
    let names = crate::features::statement_names(project, Some(&java), &method, body);
    for spec in params {
        let known = names.iter().find(|(name, _)| *name == spec.name);
        let ty = match (known, method.params.as_slice()) {
            (Some((_, ty)), _) => ty.as_str(),
            // 唯一的简单参数，SQL 里用什么名字都行。
            (None, [param])
                if crate::syntax::java::is_scalar(crate::syntax::java::base_type(&param.ty)) =>
            {
                param.ty.as_str()
            }
            _ => continue,
        };
        if let Some(kind) = param_type_of(ty) {
            spec.default_type = kind;
        }
    }
}

fn param_type_of(ty: &str) -> Option<SqlParamType> {
    let ty = ty.trim();
    if ty.ends_with("[]") {
        return Some(SqlParamType::Array);
    }
    let simple = ty.split('<').next()?.trim().rsplit('.').next()?;
    Some(match simple {
        "int" | "long" | "short" | "byte" | "double" | "float" | "Integer" | "Long" | "Short"
        | "Byte" | "Double" | "Float" | "BigDecimal" | "BigInteger" | "Number" => {
            SqlParamType::Number
        }
        "boolean" | "Boolean" => SqlParamType::Boolean,
        "List" | "Collection" | "Set" => SqlParamType::Array,
        "String" | "char" | "Character" | "Date" | "LocalDate" | "LocalDateTime" | "LocalTime"
        | "Timestamp" => SqlParamType::String,
        _ => return None,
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
fn statement_sql_preview(source: &str, statement: &XmlNode) -> String {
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
fn render_form(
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

/// 校验语句标签为 `<select>` 且自身及 `<include>` 片段不包含 `${}` 文本直拼占位符。
fn ensure_safe_statement(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
) -> Result<(), Error> {
    if !statement.tag.eq_ignore_ascii_case("select") {
        return Err(Error::Invalid(tr!(
            "当前语句不支持运行，仅支持执行 SELECT 查询语句",
            "Only SELECT statements can be run"
        )));
    }
    ensure_no_raw_interpolation(source, mapper, statement, &BTreeSet::new(), 0)
}

/// 递归检查语句与 `<include>` 片段中是否存在 `${}`，阻止任意文本拼接注入。
///
/// `fixed` 是外层 `<include>` 的 `<property>` 给出的名字：值写死在 XML 里，`${alias}` 引用它们没有风险。
fn ensure_no_raw_interpolation(
    source: &str,
    mapper: &MapperXml,
    node: &XmlNode,
    fixed: &BTreeSet<String>,
    depth: usize,
) -> Result<(), Error> {
    if depth > 16 {
        return Err(Error::Invalid(tr!(
            "include 嵌套超过 16 层",
            "More than 16 nested includes"
        )));
    }
    let refused = || {
        Error::Invalid(tr!(
            "安全限制：不支持运行包含 ${{}} 文本拼接占位符的语句，请改用 #{{}} 参数占位符",
            "For safety, statements with ${{}} are not run. Use #{{}} instead"
        ))
    };
    if node.tag == "include" {
        let mut inner = fixed.clone();
        for child in &node.children {
            if child.tag != "property" {
                continue;
            }
            let value = child.attr_value("value").unwrap_or("");
            if contains_raw_interpolation(value, fixed) {
                return Err(refused());
            }
            // `<bind>` 有同名变量时分不清引用的是哪个，不当成写死的。
            if let Some(name) = child.attr_value("name")
                && !(mapper.statements.iter())
                    .chain(&mapper.fragments)
                    .any(|node| declares_bind(node, name))
            {
                inner.insert(name.to_owned());
            }
        }
        if let Some(refid) = node.attr_value("refid")
            && let Some(fragment) = mapper
                .fragments
                .iter()
                .find(|fragment| fragment.attr_value("id") == Some(refid))
        {
            ensure_no_raw_interpolation(source, mapper, fragment, &inner, depth + 1)?;
        }
        return Ok(());
    }
    if node.self_closing {
        return Ok(());
    }
    let Some((open_end, close_start)) = node_inner_bounds(source, node) else {
        return Ok(());
    };
    // `<foreach item>` 的同名变量会盖住写死的值，里面是用户填的参数。
    let mut inner = fixed.clone();
    if node.tag == "foreach" {
        for (attr, default) in [("item", "item"), ("index", "index")] {
            inner.remove(node.attr_value(attr).unwrap_or(default));
        }
    }
    let mut cursor = open_end;
    for child in &node.children {
        if child.start < cursor || child.end > close_start {
            continue;
        }
        if contains_raw_interpolation(&strip_xml_comments(&source[cursor..child.start]), &inner) {
            return Err(refused());
        }
        ensure_no_raw_interpolation(source, mapper, child, &inner, depth)?;
        cursor = child.end;
    }
    if contains_raw_interpolation(&strip_xml_comments(&source[cursor..close_start]), &inner) {
        return Err(refused());
    }
    Ok(())
}

fn declares_bind(node: &XmlNode, name: &str) -> bool {
    (node.tag == "bind" && node.attr_value("name").map(str::trim) == Some(name.trim()))
        || node.children.iter().any(|child| declares_bind(child, name))
}

/// 文本里有没有 `${}`，引用 `fixed` 里的名字不算。
fn contains_raw_interpolation(text: &str, fixed: &BTreeSet<String>) -> bool {
    let known = param_refs(text)
        .iter()
        .filter(|reference| reference.kind == '$' && fixed.contains(&reference.expr))
        .count();
    text.matches("${").count() > known
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SqlToken {
    Word(String),
    /// 带引号的标识符，不含外层引号。
    QuotedIdent(String),
    StringLiteral,
    /// 没有闭合的引号，后面全在引号里。
    Unclosed,
    Semicolon,
    LParen,
    RParen,
    Dot,
    Other,
}

/// 严格校验渲染后的最终 SQL 为单条只读查询语句，阻止写操作、多语句及行锁子句。
fn ensure_readonly_query(sql: &str, dialect: SqlDialect) -> Result<(), Error> {
    if sql.contains('\0') {
        return Err(Error::Invalid(tr!(
            "SQL 不能包含 NUL 字符",
            "The SQL cannot contain NUL"
        )));
    }
    let mut closed = false;
    for reading in readings(dialect) {
        let tokens = tokenize_sql(sql, *reading)?;
        // 按这种断法引号没闭合：服务器真这样断词就会报语法错误，前面那段又查过是单条查询，没有别的会执行。
        // 只要还有一种断法是完整的就放行，`LIKE '%\_%' ESCAPE '\'` 才能用。
        closed |= tokens.last() != Some(&SqlToken::Unclosed);
        validate_readonly_tokens(&tokens, reading.dialect)?;
    }
    if closed {
        Ok(())
    } else {
        Err(Error::Invalid(tr!(
            "SQL 里的字符串或引号标识符没有闭合",
            "A SQL string or quoted identifier is not closed"
        )))
    }
}

/// 一种断词方式。
#[derive(Clone, Copy)]
struct Reading {
    dialect: SqlDialect,
    /// `'…'` 里的反斜杠是转义符。
    single: bool,
    /// `"…"` 里的反斜杠是转义符。
    double: bool,
}

const fn reading(dialect: SqlDialect, single: bool, double: bool) -> Reading {
    Reading {
        dialect,
        single,
        double,
    }
}

/// 服务器可能采用的断词方式，每一种都安全才放行。
///
/// MySQL 的反斜杠和双引号受 `sql_mode`（`NO_BACKSLASH_ESCAPES`、`ANSI_QUOTES`）影响，PostgreSQL 的反斜杠受
/// `standard_conforming_strings` 影响；通用 JDBC 不知道背后是哪种库，几种都要检查。
fn readings(dialect: SqlDialect) -> &'static [Reading] {
    const MYSQL: [Reading; 3] = [
        reading(SqlDialect::MySql, true, true),
        reading(SqlDialect::MySql, true, false),
        reading(SqlDialect::MySql, false, false),
    ];
    const POSTGRES: [Reading; 2] = [
        reading(SqlDialect::Postgres, true, false),
        reading(SqlDialect::Postgres, false, false),
    ];
    match dialect {
        SqlDialect::MySql => &MYSQL,
        SqlDialect::Postgres => &POSTGRES,
        SqlDialect::ClickHouse => &const { [reading(SqlDialect::ClickHouse, true, true)] },
        SqlDialect::SqlServer => &const { [reading(SqlDialect::SqlServer, false, false)] },
        SqlDialect::Oracle => &const { [reading(SqlDialect::Oracle, false, false)] },
        SqlDialect::Sqlite => &const { [reading(SqlDialect::Sqlite, false, false)] },
        SqlDialect::Standard => {
            &const {
                [
                    reading(SqlDialect::Standard, false, false),
                    reading(SqlDialect::SqlServer, false, false),
                    reading(SqlDialect::Oracle, false, false),
                    reading(SqlDialect::ClickHouse, true, true),
                    MYSQL[0],
                    MYSQL[1],
                    MYSQL[2],
                    POSTGRES[0],
                    POSTGRES[1],
                ]
            }
        }
    }
}

/// 名字像查询、实际会改数据、改会话或断开别人连接的函数。用户自己写的函数认不出来。
fn function_has_side_effects(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "SETVAL",
        "NEXTVAL",
        "SET_CONFIG",
        "PG_NOTIFY",
        "PG_RELOAD_CONF",
        "PG_ROTATE_LOGFILE",
        "PG_SWITCH_WAL",
        "PG_SWITCH_XLOG",
        "PG_PROMOTE",
        "PG_START_BACKUP",
        "PG_STOP_BACKUP",
        "PG_STAT_STATEMENTS_RESET",
        "LO_CREAT",
        "LO_CREATE",
        "LO_FROM_BYTEA",
        "LO_IMPORT",
        "LO_EXPORT",
        "LO_PUT",
        "LO_TRUNCATE",
        "LO_UNLINK",
        "LOWRITE",
        "GET_LOCK",
        "RELEASE_LOCK",
        "RELEASE_ALL_LOCKS",
        "OPENQUERY",
        "OPENROWSET",
        "OPENDATASOURCE",
        "LOAD_EXTENSION",
        "SYS_EXEC",
        "SYS_EVAL",
    ];
    const PREFIXES: &[&str] = &[
        "DBLINK",
        "PG_TERMINATE_",
        "PG_CANCEL_",
        "PG_ADVISORY_",
        "PG_BACKUP_",
        "PG_TRY_ADVISORY_",
        "PG_CREATE_",
        "PG_DROP_",
        "PG_COPY_",
        "PG_FILE_",
        "PG_LOGICAL_",
        "PG_REPLICATION_",
        "PG_STAT_RESET",
        "PG_WAL_REPLAY_",
        // 参数是另一条 SQL，里面还能再调用上面这些。
        "QUERY_TO_XML",
    ];
    let name = name.to_ascii_uppercase();
    // `U&"set\0076al"` 这种转义写法不展开，直接按有副作用处理。
    name.contains('\\')
        || NAMES.contains(&name.as_str())
        || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// SQL Server 的语句之间可以不写分号，`SELECT 1 SHUTDOWN` 是两条。这些都是保留字，不会是没加方括号的列名。
const SQL_SERVER_STATEMENTS: &[&str] = &[
    "ADD",
    "BACKUP",
    "BEGIN",
    "BULK",
    "CHECKPOINT",
    "DBCC",
    "DECLARE",
    "DENY",
    "DUMP",
    "KILL",
    "RECONFIGURE",
    "RESTORE",
    "REVERT",
    "SAVE",
    "SETUSER",
    "SHUTDOWN",
    "TRIGGER",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WRITETEXT",
];

fn validate_readonly_tokens(tokens: &[SqlToken], dialect: SqlDialect) -> Result<(), Error> {
    let mut tokens = tokens.to_vec();
    if matches!(tokens.last(), Some(SqlToken::Semicolon)) {
        tokens.pop();
    }
    if tokens.is_empty() {
        return Err(Error::Invalid(tr!("SQL 语句为空", "The SQL is empty")));
    }
    if tokens.contains(&SqlToken::Semicolon) {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行单条只读查询，不支持多语句 SQL",
            "For safety, only one read-only query can be run at a time"
        )));
    }
    let first_non_paren = tokens
        .iter()
        .find(|token| !matches!(token, SqlToken::LParen));
    let Some(SqlToken::Word(leading)) = first_non_paren else {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行 SELECT / WITH 只读查询语句",
            "For safety, only read-only SELECT / WITH queries can be run"
        )));
    };
    if !matches!(leading.as_str(), "SELECT" | "WITH") {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行 SELECT / WITH 只读查询，已拒绝 {leading} 语句",
            "For safety, only read-only SELECT / WITH queries can be run. {leading} was refused"
        )));
    }
    if leading == "WITH"
        && !tokens
            .iter()
            .any(|token| matches!(token, SqlToken::Word(w) if w == "SELECT"))
    {
        return Err(Error::Invalid(tr!(
            "安全限制：WITH 查询必须包含只读 SELECT 语句",
            "For safety, a WITH query must contain a read-only SELECT"
        )));
    }
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1);
        if let SqlToken::Word(name) | SqlToken::QuotedIdent(name) = token
            && matches!(next, Some(SqlToken::LParen))
            && function_has_side_effects(name)
        {
            return Err(Error::Invalid(tr!(
                "安全限制：函数 {name} 会改动数据或影响其他连接，请在查询控制台里执行",
                "For safety, {name} is not run here: it changes data or affects other connections. Use the Query Console"
            )));
        }
        let SqlToken::Word(word) = token else {
            continue;
        };
        let prev = index.checked_sub(1).and_then(|i| tokens.get(i));
        // Oracle 取序列的下一个值写成 `seq.NEXTVAL`，别的库写成 `NEXT VALUE FOR seq`。
        if (dialect == SqlDialect::Oracle
            && word == "NEXTVAL"
            && matches!(prev, Some(SqlToken::Dot)))
            || (word == "NEXT"
                && matches!(next, Some(SqlToken::Word(w)) if w == "VALUE")
                && matches!(tokens.get(index + 2), Some(SqlToken::Word(w)) if w == "FOR"))
        {
            return Err(Error::Invalid(tr!(
                "安全限制：取序列的下一个值会改动序列，请在查询控制台里执行",
                "For safety, taking the next value of a sequence is not run here: it changes the sequence. Use the Query Console"
            )));
        }
        // `t.delete` 是列名。`1. DELETE` 不是：小数点属于数字。
        if matches!(prev, Some(SqlToken::Dot))
            && matches!(
                index.checked_sub(2).and_then(|i| tokens.get(i)),
                Some(SqlToken::Word(_) | SqlToken::QuotedIdent(_) | SqlToken::RParen)
            )
        {
            continue;
        }
        if dialect == SqlDialect::SqlServer
            && SQL_SERVER_STATEMENTS.contains(&word.as_str())
            // MySQL 的 `USE INDEX (…)`；`index` 是保留字，不会是要切换过去的库名。
            && !(word == "USE"
                && matches!(next, Some(SqlToken::Word(w)) if matches!(w.as_str(), "INDEX" | "KEY")))
        {
            return Err(Error::Invalid(tr!(
                "安全限制：只读查询中禁止使用 {word} 关键字",
                "For safety, {word} is not allowed in a read-only query"
            )));
        }
        match word.as_str() {
            // `INSERT(str, 1, 2, 'x')` 是 MySQL 的字符串函数；插入语句后面要先写表名。
            "INSERT" if matches!(next, Some(SqlToken::LParen)) => {}
            // 这些只能写在语句开头。除了 SQL Server，前面都得有分号，走到这里说明它是列名或别名。
            "RENAME" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "CALL" | "EXEC" | "EXECUTE"
            | "COPY" | "LOAD" | "IMPORT" | "PRAGMA" | "VACUUM" | "ATTACH" | "DETACH" | "UNLOCK"
                if dialect != SqlDialect::SqlServer => {}
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "UPSERT" | "CREATE" | "ALTER" | "DROP"
            | "RENAME" | "GRANT" | "REVOKE" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "CALL"
            | "EXEC" | "EXECUTE" | "COPY" | "LOAD" | "IMPORT" | "PRAGMA" | "VACUUM" | "ATTACH"
            | "DETACH" | "INTO" | "OUTFILE" | "DUMPFILE" | "LOCK" | "UNLOCK" => {
                return Err(Error::Invalid(tr!(
                    "安全限制：只读查询中禁止使用 {word} 关键字",
                    "For safety, {word} is not allowed in a read-only query"
                )));
            }
            "SET" => {
                // 允许 CAST(... AS CHAR CHARACTER SET utf8mb4) 中的字符集声明。
                if !matches!(prev, Some(SqlToken::Word(prev_word)) if prev_word == "CHARACTER") {
                    return Err(Error::Invalid(tr!(
                        "安全限制：只读查询中禁止使用 SET 关键字",
                        "For safety, SET is not allowed in a read-only query"
                    )));
                }
            }
            "REPLACE" | "TRUNCATE" => {
                // 允许标量函数调用 REPLACE(...) / TRUNCATE(...)，拦截写操作语句。
                if !matches!(next, Some(SqlToken::LParen)) {
                    return Err(Error::Invalid(tr!(
                        "安全限制：只读查询中禁止使用 {word} 语句",
                        "For safety, {word} statements are not allowed in a read-only query"
                    )));
                }
            }
            "UPDLOCK" | "XLOCK" | "TABLOCKX" if dialect == SqlDialect::SqlServer => {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持执行带 {word} 锁提示的查询",
                    "For safety, queries with the lock hint {word} are not run"
                )));
            }
            "FOR" => {
                let next2 = tokens.get(index + 2);
                let next3 = tokens.get(index + 3);
                let is_row_lock = matches!(
                    next,
                    Some(SqlToken::Word(w)) if matches!(w.as_str(), "UPDATE" | "SHARE")
                ) || (matches!(next, Some(SqlToken::Word(w)) if w == "KEY")
                    && matches!(next2, Some(SqlToken::Word(w)) if w == "SHARE"))
                    || (matches!(next, Some(SqlToken::Word(w)) if w == "NO")
                        && matches!(next2, Some(SqlToken::Word(w)) if w == "KEY")
                        && matches!(next3, Some(SqlToken::Word(w)) if w == "UPDATE"));
                if is_row_lock {
                    return Err(Error::Invalid(tr!(
                        "安全限制：不支持执行带行锁子句（FOR UPDATE / FOR SHARE）的查询",
                        "For safety, queries that lock rows (FOR UPDATE / FOR SHARE) are not run"
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 扫描 SQL 词法单元；字符串、标识符和注释均按目标方言解析。
fn tokenize_sql(sql: &str, reading: Reading) -> Result<Vec<SqlToken>, Error> {
    let Reading {
        dialect,
        single: backslash_escapes,
        double: backslash_in_double,
    } = reading;
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    // PostgreSQL 的 `E'…'` 之后是第几个词法单元。
    let mut after_escape_string = None;
    let mut i = 0;
    while i < bytes.len() {
        let ch = sql[i..].chars().next().unwrap_or(' ');
        if ch.is_ascii_whitespace() || ch == '\u{b}' {
            i += 1;
            continue;
        }
        if is_ambiguous_space(ch) {
            return Err(Error::Invalid(tr!(
                "SQL 里有全角空格、不间断空格或看不见的字符（U+{:04X}），请删掉或改成普通空格",
                "The SQL contains a full-width space, a non-breaking space or an invisible character (U+{:04X}). Remove it or use a normal space",
                u32::from(ch)
            )));
        }
        if sql[i..].starts_with("--") && is_line_comment_start(dialect, bytes.get(i + 2).copied()) {
            i += 2;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if matches!(dialect, SqlDialect::MySql | SqlDialect::ClickHouse) && ch == '#' {
            i += 1;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if dialect == SqlDialect::ClickHouse && sql[i..].starts_with("//") {
            i += 2;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if sql[i..].starts_with("/*") {
            if dialect == SqlDialect::MySql
                && (sql[i + 2..].starts_with('!')
                    || sql[i + 2..].starts_with("M!")
                    || sql[i + 2..].starts_with("m!"))
            {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持包含可执行条件注释 /*! ... */ 或 /*M! ... */ 的 SQL",
                    "For safety, SQL with executable comments /*! ... */ or /*M! ... */ is not run"
                )));
            }
            let nested = matches!(
                dialect,
                SqlDialect::Postgres | SqlDialect::SqlServer | SqlDialect::ClickHouse
            );
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if nested && sql[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else if sql[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += sql[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            if depth > 0 {
                return Err(Error::Invalid(tr!(
                    "SQL 块注释未闭合",
                    "A SQL block comment is not closed"
                )));
            }
            continue;
        }

        // `U&"set!0076al" UESCAPE '!'` 能把函数名写成认不出来的样子，正常查询用不到。
        if dialect == SqlDialect::Postgres && starts_with_ignore_ascii_case(&sql[i..], "u&\"") {
            return Err(Error::Invalid(tr!(
                "安全限制：不支持 U&\"…\" 写法的标识符",
                "For safety, SQL with U&\"...\" identifiers is not run"
            )));
        }
        // SQLite 的参数可以带括号，里面的引号不算引号：`$a(')`。值都已经代入，不会再有参数。
        if dialect == SqlDialect::Sqlite
            && matches!(ch, '$' | '@' | ':' | '#')
            && sql[i + 1..]
                .trim_start_matches(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | ':') || !c.is_ascii()
                })
                .starts_with('(')
        {
            return Err(Error::Invalid(tr!(
                "安全限制：SQL 里还有没代入值的参数",
                "For safety, SQL that still has a parameter is not run"
            )));
        }
        // 先处理带前缀的字符串，避免 E'...'、U&'...'、q'[...]' 被误拆成标识符和普通引号。
        if let Some(end) = consume_prefixed_string(sql, i, dialect, backslash_escapes)? {
            let Some(end) = end else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            tokens.push(SqlToken::StringLiteral);
            if dialect == SqlDialect::Postgres && matches!(ch, 'e' | 'E') {
                after_escape_string = Some(tokens.len());
            }
            i = end;
            continue;
        }
        // 新版 MySQL 也有美元引号，旧版没有，两种断词结果不同。
        if ch == '$' && dialect == SqlDialect::MySql && dollar_quote_tag_len(&sql[i..]).is_some() {
            return Err(Error::Invalid(tr!(
                "安全限制：不支持包含 $$ 的 SQL",
                "For safety, SQL with $$ is not run"
            )));
        }
        if ch == '$'
            && matches!(dialect, SqlDialect::Postgres | SqlDialect::ClickHouse)
            && let Some(end) = consume_dollar_quote(sql, i, dialect == SqlDialect::Postgres)?
        {
            i = end;
            tokens.push(SqlToken::StringLiteral);
            continue;
        }
        if ch == '\'' {
            // PostgreSQL 里隔着换行的两段字符串是同一个，第二段沿用 `E'…'` 的反斜杠规则，两种断法都不对。
            if after_escape_string == Some(tokens.len()) {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持分成几段写的 E'…' 字符串，请写成一段",
                    "For safety, an E'...' string written in several parts is not run. Write it as one"
                )));
            }
            let allow_backslash = backslash_escapes
                && matches!(
                    dialect,
                    SqlDialect::MySql | SqlDialect::Postgres | SqlDialect::ClickHouse
                );
            let Some(end) = consume_quoted(sql, i, b'\'', allow_backslash) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::StringLiteral);
            continue;
        }
        if ch == '"' {
            let start = i + 1;
            let Some(end) = consume_quoted(sql, i, b'"', backslash_in_double) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        if ch == '`'
            && matches!(
                dialect,
                SqlDialect::MySql | SqlDialect::Sqlite | SqlDialect::ClickHouse
            )
        {
            let allow_backslash = dialect == SqlDialect::ClickHouse;
            let start = i + 1;
            let Some(end) = consume_quoted(sql, i, b'`', allow_backslash) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        if ch == '[' && matches!(dialect, SqlDialect::Sqlite | SqlDialect::SqlServer) {
            let allow_double = dialect == SqlDialect::SqlServer;
            let start = i + 1;
            i = consume_bracket(sql, i, allow_double)?;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        match ch {
            ';' => {
                tokens.push(SqlToken::Semicolon);
                i += 1;
            }
            '(' => {
                tokens.push(SqlToken::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(SqlToken::RParen);
                i += 1;
            }
            '.' => {
                tokens.push(SqlToken::Dot);
                i += 1;
            }
            _ if ch.is_ascii_digit() => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                // `1.` 是一个完整的数字，后面可以直接接下一条语句。
                if bytes.get(i) == Some(&b'.') {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                // 指数也是数字的一部分，`1e5.` 后面的词不是它的列。
                let exponent = sql[i..].strip_prefix(['e', 'E']).map(|rest| {
                    let digits = rest.strip_prefix(['+', '-']).unwrap_or(rest);
                    (rest.len() - digits.len(), digits)
                });
                if let Some((sign, digits)) = exponent {
                    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
                    if count > 0 {
                        i += 1 + sign + count;
                    }
                }
                tokens.push(SqlToken::Other);
            }
            // 汉字等也能开头或出现在标识符里：`中$$` 是一个名字，不是美元引号。
            _ if ch.is_ascii_alphabetic() || ch == '_' || !ch.is_ascii() => {
                let start = i;
                while let Some(c) = sql[i..].chars().next()
                    && (c.is_ascii_alphanumeric()
                        || matches!(c, '_' | '$')
                        || (!c.is_ascii() && !is_ambiguous_space(c)))
                {
                    i += c.len_utf8();
                }
                tokens.push(SqlToken::Word(sql[start..i].to_ascii_uppercase()));
            }
            _ => {
                tokens.push(SqlToken::Other);
                i += ch.len_utf8();
            }
        }
    }
    Ok(tokens)
}

/// 普通空白以外的空格和零宽字符：有的库当空白，有的当标识符的一部分，断词结果不一样。
fn is_ambiguous_space(ch: char) -> bool {
    !ch.is_ascii()
        && (ch.is_whitespace()
            || matches!(ch, '\u{ad}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}'))
}

/// 行注释的结尾。单独的回车在 PostgreSQL 里也结束注释，在 MySQL 里不结束，含义不确定就不执行。
fn skip_line_comment(sql: &str, start: usize) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' {
        if bytes[i] == b'\r' && !matches!(bytes.get(i + 1), None | Some(b'\n')) {
            return Err(Error::Invalid(tr!(
                "SQL 注释里有单独的回车符，请改成换行",
                "A SQL comment contains a lone carriage return. Use a line break"
            )));
        }
        i += 1;
    }
    Ok(i)
}

fn is_line_comment_start(dialect: SqlDialect, next: Option<u8>) -> bool {
    if dialect != SqlDialect::MySql {
        return true;
    }
    // MySQL 的 -- 注释要求第二个连字符后是空白或控制字符，否则只是两个减号。
    next.is_none_or(|byte| byte <= 0x20 || byte == 0x7f)
}

/// 带前缀的字符串（`E'…'`、`N'…'`、`q'[…]'`）的结尾；外层 `None` 是没有前缀字符串，里层 `None` 是没闭合。
fn consume_prefixed_string(
    sql: &str,
    start: usize,
    dialect: SqlDialect,
    backslash_escapes: bool,
) -> Result<Option<Option<usize>>, Error> {
    let rest = &sql[start..];
    let quoted = |prefix: &str, backslash: bool| {
        starts_with_ignore_ascii_case(rest, prefix)
            .then(|| consume_quoted(sql, start + prefix.len() - 1, b'\'', backslash))
    };
    Ok(match dialect {
        SqlDialect::Postgres => quoted("u&'", false)
            .or_else(|| quoted("e'", true))
            .or_else(|| {
                ["n'", "b'", "x'"]
                    .iter()
                    .find_map(|prefix| quoted(prefix, false))
            }),
        SqlDialect::MySql => quoted("n'", backslash_escapes),
        SqlDialect::SqlServer => quoted("n'", false),
        SqlDialect::Oracle => {
            for prefix in ["q'", "nq'"] {
                if starts_with_ignore_ascii_case(rest, prefix) {
                    return consume_oracle_q_quote(sql, start + prefix.len())
                        .map(|end| Some(Some(end)));
                }
            }
            quoted("n'", false)
        }
        _ => None,
    })
}

fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// 引号的结尾，没闭合时是 `None`。连写两个引号表示引号本身。
fn consume_quoted(sql: &str, start: usize, quote: u8, backslash: bool) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        let byte = bytes[i];
        if backslash && byte == b'\\' {
            i += 1;
        } else if byte == quote {
            if bytes.get(i + 1) != Some(&quote) {
                return Some(i + 1);
            }
            i += 1;
        }
        i += sql.get(i..)?.chars().next()?.len_utf8();
    }
    None
}

fn consume_bracket(sql: &str, start: usize, allow_double: bool) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b']' {
            if allow_double && bytes.get(i + 1) == Some(&b']') {
                i += 2;
                continue;
            }
            return Ok(i + 1);
        }
        i += sql[i..].chars().next().map_or(1, char::len_utf8);
    }
    Err(Error::Invalid(tr!(
        "SQL 方括号标识符未闭合",
        "A bracketed SQL identifier is not closed"
    )))
}

fn consume_oracle_q_quote(sql: &str, delimiter_start: usize) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let Some(&delimiter) = bytes.get(delimiter_start) else {
        return Err(Error::Invalid(tr!(
            "Oracle q-quote 字符串未闭合",
            "An Oracle q-quote string is not closed"
        )));
    };
    if delimiter > 0x7f {
        return Err(Error::Invalid(tr!(
            "Oracle q-quote 仅支持 ASCII 分隔符",
            "An Oracle q-quote delimiter must be ASCII"
        )));
    }
    let closing = match delimiter {
        b'[' => b']',
        b'{' => b'}',
        b'(' => b')',
        b'<' => b'>',
        b'\'' => {
            return Err(Error::Invalid(tr!(
                "Oracle q-quote 分隔符无效",
                "Invalid Oracle q-quote delimiter"
            )));
        }
        _ => delimiter,
    };
    let mut i = delimiter_start + 1;
    while i < bytes.len() {
        if bytes[i] == closing && bytes.get(i + 1) == Some(&b'\'') {
            return Ok(i + 2);
        }
        i += sql[i..].chars().next().map_or(1, char::len_utf8);
    }
    Err(Error::Invalid(tr!(
        "Oracle q-quote 字符串未闭合",
        "An Oracle q-quote string is not closed"
    )))
}

/// 识别 PostgreSQL/ClickHouse 的 dollar-quoted 字符串起始标记（`$$` 或 `$tag$`）。
fn dollar_quote_tag_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    if bytes.get(1) == Some(&b'$') {
        return Some(2);
    }
    let second = *bytes.get(1)?;
    if !(second.is_ascii_alphabetic() || second == b'_' || second >= 0x80) {
        return None;
    }
    let mut idx = 2;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte == b'$' {
            return Some(idx + 1);
        }
        if !(byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80) {
            return None;
        }
        idx += 1;
    }
    None
}

fn consume_dollar_quote(
    sql: &str,
    start: usize,
    require_closing: bool,
) -> Result<Option<usize>, Error> {
    let Some(tag_len) = dollar_quote_tag_len(&sql[start..]) else {
        return Ok(None);
    };
    let tag = &sql[start..start + tag_len];
    let content_start = start + tag_len;
    if let Some(relative_end) = sql[content_start..].find(tag) {
        return Ok(Some(content_start + relative_end + tag_len));
    }
    if require_closing {
        return Err(Error::Invalid(tr!(
            "SQL 美元引号字符串未闭合",
            "A dollar-quoted SQL string is not closed"
        )));
    }
    Ok(None)
}

/// 将网页表单字段转换为 MyBatis 求值上下文，并支持点号嵌套参数与 JSON 数组。
fn form_parameters(params: &[SqlParamSpec], fields: &Value) -> Result<Value, Error> {
    if params.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let fields = fields.as_object().ok_or_else(|| {
        Error::Invalid(tr!(
            "SQL 参数表单格式错误",
            "The parameter form is malformed"
        ))
    })?;
    let mut root = Map::new();
    for spec in params {
        let name = &spec.name;
        let field = fields
            .get(name)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Invalid(tr!("缺少参数：{name}", "Missing parameter: {name}")))?;
        let kind = field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(spec.default_type.as_str());
        let raw = field.get("value").and_then(Value::as_str).unwrap_or("");
        // 留空就是没传：空字符串会让 `<if test="name != null">` 误成立。
        let kind = if raw.trim().is_empty() { "null" } else { kind };
        let value = match kind {
            "number" => {
                let parsed: Value = serde_json::from_str(raw).map_err(|_| {
                    Error::Invalid(tr!(
                        "参数 {name} 必须是数字",
                        "The parameter {name} must be a number"
                    ))
                })?;
                if !parsed.is_number() {
                    return Err(Error::Invalid(tr!(
                        "参数 {name} 必须是数字",
                        "The parameter {name} must be a number"
                    )));
                }
                ensure_exact_numbers(name, raw)?;
                parsed
            }
            "boolean" => match raw {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => {
                    return Err(Error::Invalid(tr!(
                        "参数 {name} 必须是 true 或 false",
                        "The parameter {name} must be true or false"
                    )));
                }
            },
            "array" => {
                let parsed: Value = serde_json::from_str(raw).map_err(|_| {
                    Error::Invalid(tr!(
                        "参数 {name} 必须是合法的 JSON 数组，例如 [1, 2]",
                        "The parameter {name} must be a valid JSON array such as [1, 2]"
                    ))
                })?;
                if !parsed.is_array() {
                    return Err(Error::Invalid(tr!(
                        "参数 {name} 必须是 JSON 数组，例如 [1, 2]",
                        "The parameter {name} must be a JSON array such as [1, 2]"
                    )));
                }
                ensure_exact_numbers(name, raw)?;
                parsed
            }
            "null" => Value::Null,
            _ => Value::String(raw.to_owned()),
        };
        insert_parameter(&mut root, name, value)?;
    }
    Ok(Value::Object(root))
}

/// 小数和超过 u64 的整数按双精度保存，位数太多时会悄悄变成另一个数，查出来的结果就不对。
fn ensure_exact_numbers(name: &str, json: &str) -> Result<(), Error> {
    let mut rest = json;
    while let Some(start) = rest.find(|c: char| c == '"' || c == '-' || c.is_ascii_digit()) {
        rest = &rest[start..];
        if rest.starts_with('"') {
            // 字符串里的数字原样传递。
            let mut escaped = false;
            let end = rest[1..].find(|c: char| {
                let closing = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                closing
            });
            rest = end.map_or("", |end| &rest[end + 2..]);
            continue;
        }
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E')))
            .unwrap_or(rest.len());
        let number = &rest[..end];
        let kept = serde_json::from_str::<Value>(number).unwrap_or_default();
        if decimal_digits(number) != decimal_digits(&kept.to_string()) {
            return Err(Error::Invalid(tr!(
                "参数 {name} 的 {number} 位数太多，按数字传会丢精度，请把类型改成字符串（数组里给它加上双引号）",
                "{number} in the parameter {name} has too many digits to be passed exactly as a number. Use the string type, or quote it in an array"
            )));
        }
        rest = &rest[end..];
    }
    Ok(())
}

/// 十进制数的有效数字和指数：`1.50`、`15e-1` 相同。
fn decimal_digits(number: &str) -> (bool, String, i64) {
    let (mantissa, exponent) = number.split_once(['e', 'E']).unwrap_or((number, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{}{fraction}", whole.trim_start_matches('-'));
    let digits = digits.trim_start_matches('0');
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() {
        return (false, String::new(), 0);
    }
    let dropped = (digits.len() - kept.len()) as i64;
    let exponent = exponent.parse().unwrap_or(0) - fraction.len() as i64 + dropped;
    (number.starts_with('-'), kept.to_owned(), exponent)
}

/// 把点号参数写入嵌套对象，匹配 MyBatis 的 user.name 取值方式。
fn insert_parameter(root: &mut Map<String, Value>, name: &str, value: Value) -> Result<(), Error> {
    let mut parts = name.split('.').peekable();
    let Some(first) = parts.next() else {
        return Err(Error::Invalid(tr!(
            "参数名为空",
            "A parameter name is empty"
        )));
    };
    if parts.peek().is_none() {
        root.insert(first.to_owned(), value);
        return Ok(());
    }
    let mut current = root;
    let mut key = first;
    while parts.peek().is_some() {
        let entry = current
            .entry(key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        current = entry.as_object_mut().ok_or_else(|| {
            Error::Invalid(tr!(
                "参数路径冲突：{name}",
                "Conflicting parameter paths: {name}"
            ))
        })?;
        key = parts.next().unwrap();
    }
    current.insert(key.to_owned(), value);
    Ok(())
}

/// 按 AST 作用域收集语句与 `<include>` 片段的外部参数，屏蔽 `<foreach>` 的局部循环变量。
fn collect_statement_params(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
) -> Vec<SqlParamSpec> {
    let mut params = BTreeMap::new();
    let locals = BTreeSet::new();
    collect_node_params(source, mapper, statement, &locals, 0, &mut params);
    let redundant = |name: &str, kind: SqlParamType| {
        // `req != null` 和 `req.name` 同时出现时，`req` 是对象，由它的字段带出来。
        let prefix = format!("{name}.");
        (kind != SqlParamType::Array && params.keys().any(|other| other.starts_with(&prefix)))
            // `ids.size > 0` 里的 `size` 是集合自带的，不用填。
            || name.rsplit_once('.').is_some_and(|(owner, property)| {
                matches!(property, "size" | "length" | "empty" | "isEmpty")
                    && params.get(owner) == Some(&SqlParamType::Array)
            })
    };
    params
        .iter()
        .filter(|(name, kind)| !redundant(name, **kind))
        .map(|(name, kind)| SqlParamSpec {
            name: name.clone(),
            default_type: *kind,
        })
        .collect()
}

fn record_param(
    params: &mut BTreeMap<String, SqlParamType>,
    locals: &BTreeSet<String>,
    name: &str,
    kind: SqlParamType,
) {
    // `${interval.name()}` 要填的是 `interval`，方法由预览去算。
    let name = match name.split_once('(') {
        Some((path, _)) => path.rsplit_once('.').map_or("", |(owner, _)| owner),
        None => name,
    };
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let root = name.split('.').next().unwrap_or("");
    if root.is_empty() || locals.contains(root) {
        return;
    }
    params
        .entry(name.to_owned())
        .and_modify(|existing| {
            if kind == SqlParamType::Array {
                *existing = SqlParamType::Array;
            }
        })
        .or_insert(kind);
}

/// 返回里面 `<bind>` 定义的名字：MyBatis 里它们对后面的整条语句都有效，不用用户填。
fn collect_node_params(
    source: &str,
    mapper: &MapperXml,
    node: &XmlNode,
    locals: &BTreeSet<String>,
    depth: usize,
    params: &mut BTreeMap<String, SqlParamType>,
) -> BTreeSet<String> {
    let mut binds = BTreeSet::new();
    // `<selectKey>` 是另一条语句，不在这条里执行。
    if depth > 16 || node.tag.eq_ignore_ascii_case("selectKey") {
        return binds;
    }
    if node.tag == "bind" {
        // `<bind name="name" value="'%' + name + '%'"/>`：value 里的 name 还是外面传进来的那个。
        if let Some(value) = node.attr_value("value") {
            collect_test_names_with_locals(value, locals, params);
        }
        if let Some(name) = node.attr_value("name") {
            binds.insert(name.trim().to_owned());
        }
        return binds;
    }
    if matches!(node.tag.as_str(), "if" | "when")
        && let Some(test) = node.attr_value("test")
    {
        collect_test_names_with_locals(test, locals, params);
    }
    if node.tag == "include" {
        let mut child_locals = locals.clone();
        for child in &node.children {
            if child.tag != "property" {
                continue;
            }
            if let Some(value) = child.attr_value("value") {
                for reference in param_refs(value) {
                    record_param(params, locals, &reference.expr, SqlParamType::String);
                }
            }
            if let Some(name) = child.attr_value("name")
                && !name.trim().is_empty()
            {
                child_locals.insert(name.trim().to_owned());
            }
        }
        if let Some(refid) = node.attr_value("refid")
            && let Some(fragment) = mapper
                .fragments
                .iter()
                .find(|fragment| fragment.attr_value("id") == Some(refid))
        {
            return collect_node_params(source, mapper, fragment, &child_locals, depth + 1, params);
        }
        return binds;
    }
    let mut child_locals = locals.clone();
    if node.tag == "foreach" {
        if let Some(collection) = node.attr_value("collection") {
            record_param(params, locals, collection, SqlParamType::Array);
        }
        let item = node
            .attr_value("item")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("item");
        let index = node
            .attr_value("index")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("index");
        child_locals.insert(item.to_owned());
        child_locals.insert(index.to_owned());
    }
    if node.self_closing {
        return binds;
    }
    let Some((open_end, close_start)) = node_inner_bounds(source, node) else {
        return binds;
    };
    let mut cursor = open_end;
    for child in &node.children {
        if child.start < cursor || child.end > close_start {
            continue;
        }
        let text = strip_xml_comments(&source[cursor..child.start]);
        for reference in param_refs(&text) {
            record_param(params, &child_locals, &reference.expr, SqlParamType::String);
        }
        let bound = collect_node_params(source, mapper, child, &child_locals, depth, params);
        child_locals.extend(bound.iter().cloned());
        binds.extend(bound);
        cursor = child.end;
    }
    let tail = strip_xml_comments(&source[cursor..close_start]);
    for reference in param_refs(&tail) {
        record_param(params, &child_locals, &reference.expr, SqlParamType::String);
    }
    binds
}

fn node_inner_bounds(source: &str, node: &XmlNode) -> Option<(usize, usize)> {
    let mut quote = None;
    let mut open_end = None;
    for (offset, ch) in source.get(node.start..node.end)?.char_indices() {
        match quote {
            Some(expected) if ch == expected => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => {
                open_end = Some(node.start + offset + 1);
                break;
            }
            None => {}
        }
    }
    let open_end = open_end?;
    let close_start = source[open_end..node.end]
        .rfind("</")
        .map(|offset| open_end + offset)?;
    Some((open_end, close_start))
}

/// 去除 XML 注释，保留 CDATA 与普通正文内容。
fn strip_xml_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        if let Some(comment) = tail.strip_prefix("<!--") {
            let Some(end) = comment.find("-->") else {
                return out;
            };
            rest = &comment[end + 3..];
        } else if let Some(cdata) = tail.strip_prefix("<![CDATA[") {
            let Some(end) = cdata.find("]]>") else {
                out.push_str(cdata);
                return out;
            };
            out.push_str(&cdata[..end]);
            rest = &cdata[end + 3..];
        } else {
            out.push('<');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// 执行已渲染的 SQL，并返回结果表格所需的数据。
fn execute_rendered(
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
fn select_statement<'a>(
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

/// 从动态标签的 test 表达式收集外部参数路径，跳过字符串字面量与 `.size()` 等方法段。
fn collect_test_names_with_locals(
    expression: &str,
    locals: &BTreeSet<String>,
    params: &mut BTreeMap<String, SqlParamType>,
) {
    let decoded = decode_basic_xml_entities(expression);
    let expr = decoded.as_str();
    let mut i = 0;
    while i < expr.len() {
        let ch = expr[i..].chars().next().unwrap_or(' ');
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i += ch.len_utf8();
            let mut escaped = false;
            while i < expr.len() {
                let next = expr[i..].chars().next().unwrap_or(' ');
                i += next.len_utf8();
                if escaped {
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if next == quote {
                    break;
                }
            }
            continue;
        }
        // `@org.apache.commons.lang3.StringUtils@isNotBlank(name)`：类名和方法名不是参数。
        if ch == '@' {
            let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$');
            let class = expr[i + 1..].trim_start_matches(word);
            let method = class.strip_prefix('@').unwrap_or(class);
            i = expr.len() - method.trim_start_matches(word).len();
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            let mut end = i;
            while end < expr.len() {
                let c = expr[end..].chars().next().unwrap_or(' ');
                if c.is_alphanumeric() || c == '_' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            let first_word = &expr[start..end];
            if matches!(
                first_word,
                "and"
                    | "or"
                    | "not"
                    | "null"
                    | "true"
                    | "false"
                    | "eq"
                    | "ne"
                    | "gt"
                    | "lt"
                    | "ge"
                    | "le"
                    | "neq"
                    | "gte"
                    | "lte"
            ) {
                i = end;
                continue;
            }
            // 方法调用不作为参数路径采集，如 `foo()` 或 `ids.size()`。
            let mut path_end = end;
            let mut cursor = end;
            while expr[cursor..].starts_with('.') {
                let seg_start = cursor + 1;
                let mut seg_end = seg_start;
                while seg_end < expr.len() {
                    let c = expr[seg_end..].chars().next().unwrap_or(' ');
                    if c.is_alphanumeric() || c == '_' {
                        seg_end += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if seg_end == seg_start {
                    break;
                }
                let after_ws = expr[seg_end..].trim_start();
                if after_ws.starts_with('(') {
                    cursor = seg_end;
                    break;
                }
                path_end = seg_end;
                cursor = seg_end;
            }
            if !expr[path_end..].trim_start().starts_with('(') {
                record_param(params, locals, &expr[start..path_end], SqlParamType::String);
            }
            i = cursor;
            continue;
        }
        i += ch.len_utf8();
    }
}

fn decode_basic_xml_entities(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// 校验配置文件列表，生产配置不会进入候选项。
fn ensure_configs(configs: &[SqlConfig]) -> Result<(), Error> {
    if configs.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到可用的非生产 Spring/MyBatis 数据源配置（不使用 prod、uat、pre、online 等生产或预发配置）",
            "No non-production Spring/MyBatis data source was found (production and staging ones such as prod, uat, pre and online are not used)"
        )));
    }
    Ok(())
}

const SOURCE_NAME_PREFIX: &str = "MyBatisX / ";
/// 环境名是这些时按生产处理：数据是真的，或者和生产共用。
const PRODUCTION_ENVIRONMENTS: &[&str] = &[
    "release",
    "online",
    "live",
    "pro",
    "pre",
    "stg",
    "stage",
    "staging",
    "gray",
    "grey",
    "formal",
    "official",
    "shengchan",
    "zhengshi",
    "yufa",
];
const IGNORED_DIRS: &[&str] = &[
    "target",
    "build",
    "out",
    "node_modules",
    ".git",
    ".gradle",
    ".idea",
    ".openidea",
    "dist",
    "bin",
    ".mvn",
    "coverage",
];

#[derive(Clone, Debug)]
struct ParsedConfigFile {
    path: String,
    directory: String,
    prefix: String,
    profile: Option<String>,
    /// 文件的各段，不含限定生产环境的。
    documents: Vec<BTreeMap<String, String>>,
    /// 不限定环境的那些段。
    shared: BTreeMap<String, String>,
    /// 单独用这个文件时的配置。
    values: BTreeMap<String, String>,
    production: bool,
    /// 文件里激活了生产环境。
    activates_production: bool,
}

/// 发现并解析非生产的 Spring/MyBatis 配置，并合并同目录的基础配置与 profile 配置。
fn discover_configs(project: &openidea_plugin::Project) -> Result<Vec<SqlConfig>, Error> {
    let mut paths = Vec::new();
    for pattern in [
        "**/application*.yml",
        "**/application*.yaml",
        "**/application*.properties",
        "**/application*.toml",
        "**/bootstrap*.yml",
        "**/bootstrap*.yaml",
        "**/bootstrap*.properties",
        "**/bootstrap*.toml",
    ] {
        paths.extend(project.find_files(pattern, 200)?);
    }
    paths.sort();
    paths.dedup();

    let project_root = project.root().unwrap_or_default();
    let mut parsed = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        // 只看项目里的部分：项目放在 `/work/release/` 下面，不代表它的配置都是生产。
        let relative = relative_path(&path, &project_root);
        if is_ignored_path(&relative)
            || is_production_path(&relative)
            || config_profile(&relative)
                .1
                .is_some_and(|profile| profile_expression_contains_production(&profile))
        {
            continue;
        }
        // 一个文件读不了（太大、编码不对、刚被删掉），别的照样用。
        let text = match project.read_file(&path) {
            Ok(text) => text,
            Err(error) => {
                skipped.push(tr!(
                    "读不了 {path}：{error}",
                    "Could not read {path}: {error}"
                ));
                continue;
            }
        };
        parsed.push(parse_config_file(&path, &relative, &text));
    }
    // Spring 把一个目录和它下面的 `config/` 一起读：一个公共文件激活了生产环境，别的公共文件也是生产在用的。
    let folder = |file: &ParsedConfigFile| {
        let directory = file.directory.as_str();
        directory
            .strip_suffix("/config")
            .unwrap_or(directory)
            .to_owned()
    };
    let production_folders: BTreeSet<_> = parsed
        .iter()
        .filter(|file| file.profile.is_none() && file.activates_production)
        .map(folder)
        .collect();
    parsed.retain(|file| {
        !file.production && (file.profile.is_some() || !production_folders.contains(&folder(file)))
    });

    let mut groups: BTreeMap<(String, String), Vec<ParsedConfigFile>> = BTreeMap::new();
    for file in parsed {
        groups
            .entry((file.directory.clone(), file.prefix.clone()))
            .or_default()
            .push(file);
    }

    let mut configs = Vec::new();
    let add = |path: &str,
               values: &BTreeMap<String, String>,
               profiles: &[String],
               configs: &mut Vec<SqlConfig>,
               skipped: &mut Vec<String>| {
        let relative = relative_path(path, &project_root);
        let mut label = module_qualified_name(&relative);
        if !profiles.is_empty() {
            label.push_str(&format!(" ({})", profiles.join(", ")));
        }
        for config in build_sql_configs(path, &relative, values, &label) {
            match config {
                Ok(config) => configs.push(config),
                Err(reason) => skipped.push(reason),
            }
        }
    };
    for (_, mut files) in groups {
        files.sort_by(|left, right| {
            left.profile
                .is_some()
                .cmp(&right.profile.is_some())
                .then_with(|| left.path.cmp(&right.path))
        });

        let mut base_values = BTreeMap::new();
        let mut base_path = None;
        for file in files.iter().filter(|file| file.profile.is_none()) {
            base_values.extend(file.values.clone());
            if base_path.is_none() {
                base_path = Some(file.path.clone());
            }
        }

        let mut profile_files: BTreeMap<String, Vec<&ParsedConfigFile>> = BTreeMap::new();
        for file in &files {
            if let Some(profile) = &file.profile {
                profile_files.entry(profile.clone()).or_default().push(file);
            }
        }

        let mut active_profiles = match active_profiles_from_values(&base_values) {
            Ok(profiles) => profiles,
            Err(reason) => {
                skipped.push(reason);
                continue;
            }
        };
        let members = group_members(&base_values, &active_profiles);
        // 单个文件已经判断过；`active: ${env:dev}` 和 `env: prod` 也可能分在两个公共文件里。
        if active_profiles
            .iter()
            .chain(&members)
            .any(|profile| profile_expression_contains_production(profile))
        {
            continue;
        }
        active_profiles.extend(
            members
                .into_iter()
                .filter(|member| profile_files.contains_key(member)),
        );

        for (profile, overrides) in &profile_files {
            let mut merged = BTreeMap::new();
            for file in files.iter().filter(|file| file.profile.is_none()) {
                // 公共文件里限定了别的环境的段不能带进来。
                merged.extend(file.values_for(std::slice::from_ref(profile)));
            }
            for file in overrides {
                merged.extend(file.values.clone());
            }
            if let Some(file) = overrides.first() {
                add(&file.path, &merged, &[], &mut configs, &mut skipped);
            }
        }

        if let Some(base_path) = base_path {
            if active_profiles.len() > 1 {
                let mut merged = base_values.clone();
                for profile in &active_profiles {
                    if let Some(files) = profile_files.get(profile) {
                        for file in files {
                            merged.extend(file.values.clone());
                        }
                    }
                }
                add(
                    &base_path,
                    &merged,
                    &active_profiles,
                    &mut configs,
                    &mut skipped,
                );
            } else if !active_profiles
                .iter()
                .any(|profile| profile_files.contains_key(profile))
            {
                add(&base_path, &base_values, &[], &mut configs, &mut skipped);
            }
        }
    }

    configs.sort_by_key(|config| {
        (
            !relative_path(&config.path, &project_root)
                .to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()) == "dev"),
            config.path.clone(),
        )
    });
    disambiguate_source_names(&mut configs);
    if configs.is_empty() && !skipped.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到可用的非生产数据源配置：{}",
            "No usable non-production data source was found: {}",
            skipped.into_iter().take(3).collect::<Vec<_>>().join("；")
        )));
    }
    Ok(configs)
}

/// 当多模块存在同名配置文件时，为重名项补充模块前缀或相对路径，避免数据源名称冲突。
fn disambiguate_source_names(configs: &mut [SqlConfig]) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for config in configs.iter() {
        *counts.entry(config.source.name.clone()).or_insert(0) += 1;
    }
    let duplicated: BTreeSet<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    if duplicated.is_empty() {
        return;
    }
    for config in configs.iter_mut() {
        if duplicated.contains(&config.source.name) {
            let label = module_qualified_name(&config.path);
            config.source.name = plugin_source_name(&named_label(&label, config.name.as_deref()));
        }
    }
    let mut second_counts: BTreeMap<String, usize> = BTreeMap::new();
    for config in configs.iter() {
        *second_counts.entry(config.source.name.clone()).or_insert(0) += 1;
    }
    for config in configs.iter_mut() {
        if second_counts
            .get(&config.source.name)
            .is_some_and(|count| *count > 1)
        {
            config.source.name = plugin_source_name(&config.key());
        }
    }
}

/// 从路径中提取模块前缀与文件名，例如 `module-a/src/main/resources/application-dev.yml` -> `module-a/application-dev.yml`。
fn module_qualified_name(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let file_name = config_file_name(&normalized);
    if let Some((prefix, _)) = normalized.split_once("/src/") {
        let prefix = prefix.trim_matches('/');
        if !prefix.is_empty() {
            return format!("{prefix}/{file_name}");
        }
        return file_name.to_owned();
    }
    if normalized.starts_with("src/") {
        return file_name.to_owned();
    }
    normalized
}

fn plugin_source_name(label: &str) -> String {
    let mut name = format!("{SOURCE_NAME_PREFIX}{label}");
    if name.len() <= 256 {
        return name;
    }
    let suffix = format!("…{}", short_hash(label));
    let limit = 256usize.saturating_sub(suffix.len());
    let mut end = 0;
    for (index, ch) in name.char_indices() {
        if index + ch.len_utf8() > limit {
            break;
        }
        end = index + ch.len_utf8();
    }
    name.truncate(end);
    name.push_str(&suffix);
    name
}

fn short_hash(text: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:08x}")
}

fn is_ignored_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .any(|part| IGNORED_DIRS.contains(&part.to_ascii_lowercase().as_str()))
}

/// 放配置或部署文件的目录，里面的目录名是环境。
const CONFIG_DIRS: &[&str] = &[
    "resources",
    "config",
    "configs",
    "conf",
    "profile",
    "profiles",
    "env",
    "envs",
    "deploy",
    "docker",
    "k8s",
];

fn is_production_path(path: &str) -> bool {
    let path = path.replace('\\', "/").to_lowercase();
    // `online`、`pre` 也可能是业务名：`src` 前面的是模块，在放配置的目录里才当环境名。
    let modules = path
        .rsplit_once("/src/")
        .map_or(0, |(modules, _)| modules.split('/').count());
    let mut in_config_dir = false;
    path.split('/').enumerate().any(|(at, name)| {
        let words = || name.split(|ch: char| !ch.is_ascii_alphanumeric());
        // `resources-online`、`src/main/online` 是环境，`online-edu/config` 是业务。
        let folder = at >= modules;
        in_config_dir |= CONFIG_DIRS.contains(&name)
            || (folder && words().any(|word| CONFIG_DIRS.contains(&word)));
        let environment = in_config_dir || (folder && words().count() == 1);
        name == "release" || names_production(name, environment)
    })
}

/// 小写的名字里有没有生产环境：`hc-prod`、`app_online`。`non-prod` 不算。
fn names_production(name: &str, environment: bool) -> bool {
    if contains_production_word(name) {
        return true;
    }
    let mut previous = "";
    name.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|token| {
            let production = previous != "non" && is_production_token(token, environment);
            previous = token;
            production
        })
}

/// 小写的单词是不是生产环境名。`environment` 表示这个位置写的就是环境名，可以按更宽的名单判断。
fn is_production_token(token: &str, environment: bool) -> bool {
    // prod1、prod01 是同一个环境的不同机房或分组。
    let name = token.trim_end_matches(|c: char| c.is_ascii_digit());
    // hcprod、prodcn 算；product、producer 不算，production 算。
    let has_prod = name.match_indices("prod").any(|(at, prod)| {
        let rest = &name[at + prod.len()..];
        !name[..at].ends_with("non") && (!rest.starts_with("uc") || rest.starts_with("uction"))
    });
    has_prod
        || name.starts_with("uat")
        || name.ends_with("uat")
        || name.starts_with("prd")
        || name.ends_with("prd")
        || (environment && PRODUCTION_ENVIRONMENTS.contains(&name))
}

fn contains_production_word(text: &str) -> bool {
    [
        "\u{751f}\u{4ea7}", // 生产
        "\u{7ebf}\u{4e0a}", // 线上
        "\u{6b63}\u{5f0f}", // 正式
        "\u{9884}\u{53d1}", // 预发
    ]
    .iter()
    .any(|word| text.contains(word))
}

/// 限定或激活环境的表达式里有没有生产环境，`!prod` 不算。
fn profile_expression_contains_production(expression: &str) -> bool {
    let lower = expression.to_lowercase();
    if contains_production_word(&lower) {
        return true;
    }
    let mut rest = lower.as_str();
    let mut negated = false;
    while let Some(ch) = rest.chars().next() {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .unwrap_or(rest.len());
        if end == 0 {
            negated = ch == '!' || (negated && ch.is_whitespace());
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        let name = &rest[..end];
        // 整个环境名就叫 product 时多半指生产环境；`product-service` 是业务名。
        if !negated && (name == "product" || names_production(name, true)) {
            return true;
        }
        negated = false;
        rest = &rest[end..];
    }
    false
}

#[cfg(test)]
fn parse_config(path: &str, text: &str) -> Option<SqlConfig> {
    let file = parse_config_file(path, path, text);
    if file.production {
        return None;
    }
    build_sql_configs(path, path, &file.values, &module_qualified_name(path))
        .into_iter()
        .find_map(Result::ok)
}

/// `application-dev.yml` 分成 `application` 和 `dev`。
fn config_profile(path: &str) -> (&'static str, Option<String>) {
    let file_name = config_file_name(path).to_lowercase();
    let file_stem = file_name
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem);
    for prefix in ["application", "bootstrap"] {
        if let Some(rest) = file_stem.strip_prefix(prefix) {
            if rest.is_empty() {
                return (prefix, None);
            }
            if let Some(profile) = rest.strip_prefix('-') {
                return (prefix, Some(profile.to_owned()));
            }
        }
    }
    ("", None)
}

fn parse_config_file(path: &str, relative: &str, text: &str) -> ParsedConfigFile {
    let (prefix, profile) = config_profile(path);
    // Windows 的编辑器可能在开头写 BOM，留着的话第一个键认不出来。
    let mut documents = parse_config_documents(path, text.trim_start_matches('\u{feff}'));
    // 限定云平台的段在开发机上不生效，里面多半是生产的地址。
    documents.retain(|document| {
        !["on-cloud-platform", "oncloudplatform"]
            .iter()
            .any(|key| document.contains_key(&format!("spring.config.activate.{key}")))
    });
    // 占位符引用的属性可能写在同一个文件的公共部分：`active: ${env}`、`env: prod`。
    let mut shared = BTreeMap::new();
    for document in &documents {
        if doc_on_profile(document).is_none() {
            shared.extend(document.clone());
        }
    }
    // 限定生产环境的段整段不要；限定条件解析不了时不能判断，也不要。
    let count = documents.len();
    documents.retain(|document| {
        doc_on_profile(document).is_none_or(|expression| {
            expand_placeholders(&expression, &shared)
                .is_ok_and(|expression| !profile_expression_contains_production(&expression))
        })
    });
    let has_production_document = documents.len() < count;

    let active_profiles = active_profiles_from_values(&shared);
    let activates_production = documents
        .iter()
        .any(|document| document_activates_production(document, &shared))
        || active_profiles.as_ref().map_or(true, |profiles| {
            group_members(&shared, profiles)
                .iter()
                .any(|profile| profile_expression_contains_production(profile))
        });

    let mut wanted = active_profiles.unwrap_or_default();
    wanted.extend(profile.clone());
    let (mut values, mut selected) = merge_documents(&documents, &shared, |expression| {
        // 什么都没激活时，`!prod` 的段照样用：被它换掉的数据源只有生产在用。
        // `!dev` 也成立，但不激活 dev 的多半是生产。
        excludes_only_production(expression)
            || (!wanted.is_empty() && profile_expression_matches(expression, &wanted))
    });
    // 不知道激活哪个环境，公共部分又没有数据源（或者混着生产的段）：只取一个环境的，优先 dev。
    // 几个环境合在一起会变成最后一段说了算。
    if wanted.is_empty() && (has_production_document || data_sources(&values).is_empty()) {
        let chosen = documents
            .iter()
            .filter_map(doc_on_profile)
            .filter_map(|expression| expand_placeholders(&expression, &shared).ok())
            .filter_map(|expression| Some((development_rank(&expression)?, expression)))
            .min_by_key(|(rank, _)| *rank);
        if let Some((_, chosen)) = chosen {
            (values, selected) = merge_documents(&documents, &shared, |expression| {
                expression == chosen || excludes_only_production(expression)
            });
        }
    }
    let production = is_production_path(relative)
        || profile
            .as_deref()
            .is_some_and(profile_expression_contains_production)
        || activates_production
        // 有生产的段，又没有写明是哪个开发环境的段：公共部分很可能就是生产在用的。
        || (has_production_document && !selected && profile.is_none());
    ParsedConfigFile {
        path: path.to_owned(),
        directory: normalized_parent(path),
        prefix: prefix.to_owned(),
        profile,
        documents,
        shared,
        values,
        production,
        activates_production,
    }
}

impl ParsedConfigFile {
    /// 激活 `profiles` 时的配置。
    fn values_for(&self, profiles: &[String]) -> BTreeMap<String, String> {
        merge_documents(&self.documents, &self.shared, |expression| {
            profile_expression_matches(expression, profiles)
        })
        .0
    }
}

/// 公共的段加上符合条件的段，后面的盖前面的；同时返回有没有符合条件的段。
fn merge_documents(
    documents: &[BTreeMap<String, String>],
    shared: &BTreeMap<String, String>,
    wanted: impl Fn(&str) -> bool,
) -> (BTreeMap<String, String>, bool) {
    let mut values = BTreeMap::new();
    let mut found = false;
    for document in documents {
        if let Some(expression) = doc_on_profile(document) {
            if !expand_placeholders(&expression, shared).is_ok_and(|expression| wanted(&expression))
            {
                continue;
            }
            found = true;
        }
        values.extend(document.clone());
    }
    (values, found)
}

/// 限定的环境像不像开发用的，越小越像；`!dev` 这种除了 dev 都算的，不能拿来用。
fn development_rank(expression: &str) -> Option<usize> {
    let expression = expression.to_lowercase();
    if let Some((_, negated)) = expression.split_once('!') {
        return profile_expression_contains_production(negated).then_some(4);
    }
    let names = ["dev", "local", "test"];
    Some(
        names
            .iter()
            .position(|name| expression.contains(name))
            .unwrap_or(names.len()),
    )
}

fn normalized_parent(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .rsplit_once('/')
        .map(|(directory, _)| directory.to_owned())
        .unwrap_or_default()
}

fn parse_config_documents(path: &str, text: &str) -> Vec<BTreeMap<String, String>> {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "properties" => property_documents(text)
            .iter()
            .map(|document| parse_properties(document))
            .collect(),
        "toml" => vec![parse_toml(text)],
        _ => parse_yaml_documents(text),
    }
}

/// properties 也能分段，用 `#---` 或 `!---` 隔开，每段可以限定环境。
fn property_documents(text: &str) -> Vec<String> {
    let mut documents = vec![String::new()];
    for line in text.lines() {
        if matches!(line.trim(), "#---" | "!---") {
            documents.push(String::new());
        } else if let Some(current) = documents.last_mut() {
            current.push_str(line);
            current.push('\n');
        }
    }
    documents
}

/// 键的值；列表可能逐项写成 `key[0]`、`key[1]`。
fn listed_value(values: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let items: Vec<_> = values
        .iter()
        .filter(|(name, _)| {
            name.strip_prefix(key)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('['))
        })
        .map(|(_, value)| value.as_str())
        .collect();
    (!items.is_empty()).then(|| items.join(","))
}

fn document_activates_production(
    values: &BTreeMap<String, String>,
    shared: &BTreeMap<String, String>,
) -> bool {
    let mut lookup = shared.clone();
    lookup.extend(values.clone());
    // `spring: {profiles: {active: prod}}` 这种写在一行的没有拆开，里面提到生产就不用。
    let inline = ["spring", "spring.config", "spring.config.activate"]
        .iter()
        .filter_map(|key| values.get(*key))
        .any(|value| value.starts_with('{') && profile_expression_contains_production(value));
    let imports = listed_value(values, "spring.config.import");
    if inline || imports.is_some_and(|files| profile_expression_contains_production(&files)) {
        return true;
    }
    [
        "spring.profiles.active",
        "spring.profiles.include",
        "spring.profiles.default",
    ]
    .iter()
    .filter_map(|key| listed_value(values, key))
    // 无法解析激活环境时不能判断是否生产环境，按生产配置排除。
    .any(|value| {
        expand_placeholders(&value, &lookup).map_or(true, |expanded| {
            profile_expression_contains_production(&expanded)
        })
    })
}

/// `spring.profiles.group.dev: devdb,devmq`：激活 dev 时一起激活的环境，不含 `profiles` 本身。
fn group_members(values: &BTreeMap<String, String>, profiles: &[String]) -> Vec<String> {
    let mut known = profiles.to_vec();
    let mut at = 0;
    while let Some(profile) = known.get(at) {
        let key = format!("spring.profiles.group.{profile}");
        at += 1;
        let Some(members) = listed_value(values, &key) else {
            continue;
        };
        for member in parse_profile_list(&members) {
            if !known.contains(&member) {
                known.push(member);
            }
        }
    }
    known.split_off(profiles.len())
}

fn doc_on_profile(values: &BTreeMap<String, String>) -> Option<String> {
    [
        "spring.config.activate.on-profile",
        "spring.config.activate.onprofile",
        "spring.profiles",
    ]
    .iter()
    .find_map(|key| listed_value(values, key).filter(|value| !value.is_empty()))
}

/// `!prod`、`!prod & !uat`：除了生产都成立。
fn excludes_only_production(expression: &str) -> bool {
    !expression.contains([',', '|', '('])
        && expression.to_lowercase().split('&').all(|term| {
            let name = term.trim().strip_prefix('!');
            name.is_some_and(|name| names_production(name, true))
        })
}

fn active_profiles_from_values(values: &BTreeMap<String, String>) -> Result<Vec<String>, String> {
    let mut profiles = Vec::new();
    for key in ["spring.profiles.active", "spring.profiles.include"] {
        let Some(value) = listed_value(values, key) else {
            continue;
        };
        let expanded = expand_placeholders(&value, values).map_err(|variable| {
            tr!(
                "配置中的环境变量 ${{{variable}}} 无法解析",
                "The environment variable ${{{variable}}} in the configuration has no value"
            )
        })?;
        for profile in parse_profile_list(&expanded) {
            if !profiles.contains(&profile) {
                profiles.push(profile);
            }
        }
    }
    Ok(profiles)
}

fn parse_profile_list(value: &str) -> Vec<String> {
    let mut profiles = Vec::new();
    let mut token = String::new();
    for ch in value.chars().chain(std::iter::once(',')) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            token.push(ch.to_ascii_lowercase());
        } else if !token.is_empty() {
            profiles.push(std::mem::take(&mut token));
        }
    }
    profiles
}

fn profile_expression_matches(expression: &str, active_profiles: &[String]) -> bool {
    let trimmed = expression.trim();
    if let Some(negated) = trimmed.strip_prefix('!') {
        let negated_profiles = parse_profile_list(negated);
        return !active_profiles
            .iter()
            .any(|profile| negated_profiles.contains(profile));
    }
    let profiles = parse_profile_list(trimmed);
    profiles
        .iter()
        .any(|profile| active_profiles.contains(profile))
}

/// 文件里的数据源，一个一个建；主数据源在最前，名字和以前一样，别的带上自己的名字。
fn build_sql_configs(
    path: &str,
    source_key: &str,
    values: &BTreeMap<String, String>,
    label: &str,
) -> Vec<Result<SqlConfig, String>> {
    data_sources(values)
        .into_iter()
        .enumerate()
        .map(|(index, entry)| build_sql_config(path, source_key, values, label, &entry, index == 0))
        .collect()
}

fn build_sql_config(
    path: &str,
    source_key: &str,
    values: &BTreeMap<String, String>,
    label: &str,
    entry: &DataSourceEntry,
    primary: bool,
) -> Result<SqlConfig, String> {
    if is_encrypted(&entry.url) {
        return Err(tr!(
            "{path} 的 JDBC URL 是加密的",
            "The JDBC URL in {path} is encrypted"
        ));
    }
    let mut expansion = Expansion::new(values);
    let url = expansion.expand(&entry.url).map_err(|variable| {
        tr!(
            "{path} 的 JDBC URL 包含无法解析的环境变量 ${{{variable}}}",
            "The JDBC URL in {path} uses ${{{variable}}}, which has no value"
        )
    })?;
    if let Some(name) = expansion
        .names
        .iter()
        .find(|name| names_production(name, true))
    {
        return Err(tr!(
            "{path} 的 JDBC URL 引用了生产环境的 ${{{name}}}，不使用",
            "The JDBC URL in {path} uses ${{{name}}} of a production environment, so it is left out"
        ));
    }
    let endpoint = parse_jdbc_url(&url).ok_or_else(|| {
        // URL 里可能写着密码，只说是哪种。
        let kind = jdbc_kind(&url);
        tr!(
            "{path} 的 JDBC URL 无法识别（{kind}）",
            "The JDBC URL in {path} is not recognized ({kind})"
        )
    })?;
    let username = credential(values, &entry.base, &["username", "user"], primary)
        .filter(|value| !is_encrypted(value))
        .map(|value| expand_placeholders(&value, values))
        .transpose()
        .map_err(|variable| {
            tr!(
                "{path} 的用户名包含无法解析的环境变量 ${{{variable}}}",
                "The user name in {path} uses ${{{variable}}}, which has no value"
            )
        })?
        .filter(|value| !value.is_empty());
    let password = credential(values, &entry.base, &["password"], primary)
        .and_then(|value| expand_placeholders(&value, values).ok())
        // 密文不是密码：发过去必然登录失败，还会盖掉用户在 IDE 里填的。
        .filter(|value| !value.is_empty() && !is_encrypted(value) && !druid_decrypts(values));
    let name = (!primary).then(|| entry.name.clone());
    // 每个数据源的 id 前缀不同，清理旧数据源时不会误删同一个文件里的另一个。
    let id_key = named_label(source_key, name.as_deref());
    let id = source_id(&id_key, &endpoint, username.as_deref());
    let source = PluginDataSource {
        id,
        name: plugin_source_name(&named_label(label, name.as_deref())),
        url: tls_url(&endpoint),
        options: host_safe_options(&endpoint.driver, endpoint.options),
        driver: endpoint.driver,
        host: endpoint.host,
        port: endpoint.port,
        database: endpoint.database,
        user: username,
    };
    Ok(SqlConfig {
        path: path.to_owned(),
        name,
        source,
        password,
    })
}

/// jasypt 的 `ENC(…)`、Spring Cloud Config 的 `{cipher}…`。
fn is_encrypted(value: &str) -> bool {
    let value = value.trim();
    (value.starts_with("ENC(") && value.ends_with(')')) || value.starts_with("{cipher}")
}

/// Druid 的 `connection-properties: config.decrypt=true`，这时写的密码也是密文。
fn druid_decrypts(values: &BTreeMap<String, String>) -> bool {
    values.iter().any(|(key, value)| {
        (key.ends_with(".connection-properties") || key.ends_with(".connectionproperties"))
            && value.replace(' ', "").contains("config.decrypt=true")
    })
}

/// `jdbc:dm`：只取类型，地址和参数里可能有密码。
fn jdbc_kind(url: &str) -> String {
    let kind: String = strip_prefix_ignore_ascii_case(url.trim(), "jdbc:")
        .unwrap_or("")
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
        .take(32)
        .collect();
    format!("jdbc:{kind}")
}

/// 配置里的一个数据源。
#[derive(Clone, Debug)]
struct DataSourceEntry {
    /// `slave`；没有名字的是空串。
    name: String,
    /// 用户名、密码所在的前缀，例如 `spring.datasource.dynamic.datasource.slave`。
    base: String,
    url: String,
}

/// 没有名字的数据源可以写在这些前缀下，按优先级。
const DEFAULT_SOURCES: &[&str] = &["spring.datasource", "datasource", "db"];
/// 连接池自己的配置，和外层写的是同一个数据源，优先于外层的。
const POOLS: &[&str] = &["druid", "hikari", "dbcp2", "tomcat"];

/// 列表里的一项把名字写在里面：`- name: slave`。
const ITEM_NAMES: &[&str] = &["name", "key", "id", "code", "env", "profile"];

/// 配置里的全部数据源，主数据源在最前，名字是生产环境的不要。
fn data_sources(values: &BTreeMap<String, String>) -> Vec<DataSourceEntry> {
    let mut urls: BTreeMap<&str, (bool, &str)> = BTreeMap::new();
    for (key, url) in values.iter().filter(|(_, url)| !url.is_empty()) {
        let Some(prefix) = [".url", ".jdbc-url", ".jdbcurl"]
            .iter()
            .find_map(|suffix| key.strip_suffix(suffix))
        else {
            continue;
        };
        let (base, pooled) = match prefix.rsplit_once('.') {
            Some((base, pool)) if POOLS.contains(&pool) => (base, true),
            _ => (prefix, false),
        };
        if !DEFAULT_SOURCES.contains(&base)
            && (!base.contains("datasource") || names_production(base, true))
        {
            continue;
        }
        if item_names(values, base).any(|name| names_production(&name.to_lowercase(), true)) {
            continue;
        }
        let entry = urls.entry(base).or_insert((pooled, url));
        if pooled && !entry.0 {
            *entry = (true, url);
        }
    }

    let mut out = Vec::new();
    // 几种没有名字的写法只会用到一个。
    let default = DEFAULT_SOURCES
        .iter()
        .find(|base| urls.contains_key(**base));
    for (base, (_, url)) in &urls {
        if DEFAULT_SOURCES.contains(base) && Some(base) != default {
            continue;
        }
        out.push(DataSourceEntry {
            name: item_names(values, base)
                .next()
                .map_or_else(|| data_source_name(base), str::to_owned),
            base: (*base).to_owned(),
            url: (*url).to_owned(),
        });
    }
    // 不同前缀下重名的，用完整前缀区分。
    let names: Vec<_> = out.iter().map(|entry| entry.name.clone()).collect();
    for entry in &mut out {
        if names.iter().filter(|name| **name == entry.name).count() > 1 {
            entry.name.clone_from(&entry.base);
        }
    }
    // 主数据源：没有名字的那个，其次是 `primary` 指定的（默认叫 master），再没有就取第一个。
    let primary = values
        .get("spring.datasource.dynamic.primary")
        .and_then(|name| expand_placeholders(name, values).ok())
        .map_or_else(|| "master".to_owned(), |name| name.to_ascii_lowercase());
    out.sort_by_key(|entry| {
        if DEFAULT_SOURCES.contains(&entry.base.as_str()) {
            0
        } else if entry.base.split('.').any(|part| part == primary) {
            1
        } else {
            2
        }
    });
    out
}

/// 列表里的一项（`list[0]`）自己写的名字。
fn item_names<'a>(
    values: &'a BTreeMap<String, String>,
    base: &'a str,
) -> impl Iterator<Item = &'a str> {
    ITEM_NAMES
        .iter()
        .filter(move |_| base.ends_with(']'))
        .filter_map(move |key| values.get(&format!("{base}.{key}")))
        .map(String::as_str)
        .filter(|name| !name.is_empty())
}

/// `spring.datasource.dynamic.datasource.slave`、`spring.datasource.druid.slave` 都叫 `slave`。
fn data_source_name(base: &str) -> String {
    let parts: Vec<_> = base
        .split('.')
        .filter(|part| !POOLS.contains(part))
        .collect();
    let is_source = |part: &&str| matches!(*part, "datasource" | "datasources");
    let name = match parts.iter().rposition(is_source) {
        // `order.datasource` 的名字写在前面。
        Some(at) if at > 0 && at + 1 == parts.len() => &parts[..at],
        Some(at) => &parts[at + 1..],
        None => &parts[..],
    };
    name.join(".")
}

/// 数据源的用户名或密码：先看它自己和连接池下面写的；写了但是空的，就是没有。
///
/// 只有主数据源可以用外层没有名字的那份；别的数据源是另一台服务器，不能把主数据源的密码发过去。
fn credential(
    values: &BTreeMap<String, String>,
    base: &str,
    names: &[&str],
    primary: bool,
) -> Option<String> {
    let outer = DEFAULT_SOURCES.iter().copied().filter(|outer| {
        let inside = base.strip_prefix(outer);
        primary && inside.is_some_and(|rest| rest.starts_with('.'))
    });
    let given = std::iter::once(base).chain(outer).find_map(|base| {
        let pools = POOLS.iter().map(|pool| format!("{base}.{pool}"));
        let given: Vec<_> = pools
            .chain([base.to_owned()])
            .flat_map(|prefix| names.iter().map(move |name| format!("{prefix}.{name}")))
            .filter_map(|key| values.get(&key))
            .collect();
        (!given.is_empty()).then_some(given)
    })?;
    given.into_iter().find(|value| !value.is_empty()).cloned()
}

/// 展开 `${name:default}`：先找配置里的同名属性，没有再用默认值；都没有时返回名字。
fn expand_placeholders(value: &str, values: &BTreeMap<String, String>) -> Result<String, String> {
    Expansion::new(values).expand(value)
}

struct Expansion<'a> {
    values: &'a BTreeMap<String, String>,
    /// 属性互相引用成环，或层层翻倍时到此为止。
    budget: u32,
    /// 引用过的名字，小写。
    names: Vec<String>,
}

impl<'a> Expansion<'a> {
    fn new(values: &'a BTreeMap<String, String>) -> Self {
        Self {
            values,
            budget: 256,
            names: Vec::new(),
        }
    }

    fn expand(&mut self, value: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = value;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = find_placeholder_end(after) else {
                // 没有闭合：后面可能跟着密码，只报名字。
                let is_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
                return Err(after.split(|c| !is_name(c)).next().unwrap_or("").to_owned());
            };
            let expression = &after[..end];
            let (name, default) = split_placeholder_expression(expression);
            self.budget = self
                .budget
                .checked_sub(1)
                .ok_or_else(|| name.trim().to_owned())?;
            let key = self.expand(name)?.trim().to_ascii_lowercase();
            self.names.push(key.clone());
            match (self.values.get(&key), default) {
                (Some(value), _) => out.push_str(&self.expand(value)?),
                (None, Some(default)) => out.push_str(&self.expand(default)?),
                (None, None) => return Err(name.trim().to_owned()),
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn find_placeholder_end(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = 0;
    while index < text.len() {
        if text[index..].starts_with("${") {
            depth += 1;
            index += 2;
            continue;
        }
        if text[index..].starts_with('}') {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
            index += 1;
            continue;
        }
        index += text[index..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn split_placeholder_expression(expression: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut index = 0;
    while index < expression.len() {
        if expression[index..].starts_with("${") {
            depth += 1;
            index += 2;
            continue;
        }
        if expression[index..].starts_with('}') {
            depth = depth.saturating_sub(1);
            index += 1;
            continue;
        }
        if depth == 0 && expression[index..].starts_with(':') {
            return (&expression[..index], Some(&expression[index + 1..]));
        }
        index += expression[index..].chars().next().map_or(1, char::len_utf8);
    }
    (expression, None)
}

struct JdbcEndpoint {
    driver: String,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    options: Vec<(String, String)>,
}

/// 从 JDBC URL 提取驱动、主机、端口和数据库名（支持常见关系型数据库、Oracle Thin/SID 与 SQLite）。
fn parse_jdbc_url(url: &str) -> Option<JdbcEndpoint> {
    let trimmed = url.trim();
    let raw = strip_prefix_ignore_ascii_case(trimmed, "jdbc:").unwrap_or(trimmed);
    // 打印 SQL 的代理驱动，后面才是真正的地址。
    let raw = ["p6spy:", "log4jdbc:"]
        .iter()
        .find_map(|proxy| strip_prefix_ignore_ascii_case(raw, proxy))
        .unwrap_or(raw);
    let (scheme, rest) = raw.split_once(':')?;
    match scheme.to_ascii_lowercase().as_str() {
        "sqlite" | "sqlite3" => parse_sqlite_url(rest),
        "oracle" | "oracledb" => parse_oracle_url(rest),
        "mysql" | "mariadb" => {
            // `jdbc:mysql:replication://主,从/db`：用第一台。
            let rest = ["replication:", "loadbalance:"]
                .iter()
                .find_map(|mode| strip_prefix_ignore_ascii_case(rest, mode))
                .unwrap_or(rest);
            parse_authority_jdbc_url("mysql", rest)
        }
        "postgresql" | "postgres" => parse_authority_jdbc_url("postgres", rest),
        "sqlserver" | "mssql" => parse_authority_jdbc_url("sqlServer", rest),
        "clickhouse" => parse_authority_jdbc_url("clickhouse", rest),
        _ => None,
    }
}

fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// 解析 SQLite JDBC/文件 URL，例如 `jdbc:sqlite:/path/app.db`、`jdbc:sqlite:./app.db`、`jdbc:sqlite::memory:`。
fn parse_sqlite_url(rest: &str) -> Option<JdbcEndpoint> {
    let without_slashes = rest.strip_prefix("//").unwrap_or(rest);
    let without_file =
        strip_prefix_ignore_ascii_case(without_slashes, "file:").unwrap_or(without_slashes);
    let (path_part, query) = without_file.split_once('?').unwrap_or((without_file, ""));
    let path = path_part.trim();
    if path.is_empty() {
        return None;
    }
    let mut options = Vec::new();
    for pair in query.split('&') {
        push_jdbc_option(&mut options, pair);
    }
    Some(JdbcEndpoint {
        driver: "sqlite".to_owned(),
        host: None,
        port: None,
        database: Some(path.to_owned()),
        options,
    })
}

/// 解析 Oracle URL：支持 `jdbc:oracle:thin:@//host:1521/service`、`jdbc:oracle:thin:@host:1521:sid`、
/// `jdbc:oracle:thin:@host:1521/service`、`oracle://host:1521/service` 及 TNS 描述符。
fn parse_oracle_url(rest: &str) -> Option<JdbcEndpoint> {
    if rest.starts_with("//") {
        return parse_authority_jdbc_url("oracle", rest);
    }
    let target = if let Some((_, after)) = rest.split_once("@//") {
        format!("//{after}")
    } else if let Some((_, after)) = rest.rsplit_once('@') {
        after.to_owned()
    } else {
        return None;
    };
    let target = target.trim();
    if target.starts_with("//") {
        return parse_authority_jdbc_url("oracle", target);
    }
    let (target_main, query) = target.split_once('?').unwrap_or((target, ""));
    let mut options = Vec::new();
    for pair in query.split('&') {
        push_jdbc_option(&mut options, pair);
    }
    if target_main.starts_with('(') {
        let mut endpoint = parse_oracle_tns(target_main)?;
        endpoint.options = options;
        return Some(endpoint);
    }
    let main = target_main.split(';').next().unwrap_or(target_main);
    if let Some((host_port, service)) = main.split_once('/') {
        let (host, port) = split_host_port(host_port)?;
        let database = (!service.is_empty()).then(|| service.to_owned());
        return Some(JdbcEndpoint {
            driver: "oracle".to_owned(),
            host: Some(host),
            port,
            database,
            options,
        });
    }
    let (host, port, sid) = split_oracle_sid_endpoint(main)?;
    Some(JdbcEndpoint {
        driver: "oracle".to_owned(),
        host: Some(host),
        port,
        database: sid,
        options,
    })
}

/// 解析 `host:port:sid` 或 `[ipv6]:port:sid` 形式的 Oracle Thin SID 地址。
fn split_oracle_sid_endpoint(endpoint: &str) -> Option<(String, Option<u16>, Option<String>)> {
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host.to_owned(), None, None));
        }
        let after = after.strip_prefix(':')?;
        if let Some((port_str, sid)) = after.split_once(':') {
            let port = port_str.parse::<u16>().ok()?;
            let sid = (!sid.is_empty()).then(|| sid.to_owned());
            return Some((host.to_owned(), Some(port), sid));
        }
        let port = after.parse::<u16>().ok()?;
        return Some((host.to_owned(), Some(port), None));
    }
    let parts: Vec<&str> = endpoint.split(':').collect();
    match parts.as_slice() {
        [host] if !host.is_empty() => Some(((*host).to_owned(), None, None)),
        [host, port_str] if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            Some(((*host).to_owned(), Some(port), None))
        }
        [host, port_str, sid] if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            let sid = (!sid.is_empty()).then(|| (*sid).to_owned());
            Some(((*host).to_owned(), Some(port), sid))
        }
        _ => None,
    }
}

/// 从 Oracle TNS 描述符中提取 HOST、PORT 与 SERVICE_NAME/SID。
fn parse_oracle_tns(tns: &str) -> Option<JdbcEndpoint> {
    let host = extract_tns_field(tns, "HOST")?;
    let port = extract_tns_field(tns, "PORT").and_then(|v| v.parse::<u16>().ok());
    let database = extract_tns_field(tns, "SERVICE_NAME").or_else(|| extract_tns_field(tns, "SID"));
    Some(JdbcEndpoint {
        driver: "oracle".to_owned(),
        host: Some(host),
        port,
        database,
        options: Vec::new(),
    })
}

fn extract_tns_field(tns: &str, key: &str) -> Option<String> {
    let upper = tns.to_ascii_uppercase();
    let mut offset = 0;
    while let Some(open) = upper[offset..].find('(') {
        let content_start = offset + open + 1;
        let rest_upper = upper[content_start..].trim_start();
        let ws = upper[content_start..].len() - rest_upper.len();
        if let Some(after_key) = rest_upper.strip_prefix(key) {
            let after_key_trim = after_key.trim_start();
            if let Some(after_eq) = after_key_trim.strip_prefix('=') {
                let consumed = ws + key.len() + (after_key.len() - after_key_trim.len()) + 1;
                let value_start = content_start + consumed;
                let value_end = tns[value_start..].find(')')? + value_start;
                let value = tns[value_start..value_end].trim();
                if !value.is_empty() && !after_eq.trim_start().starts_with('(') {
                    return Some(value.to_owned());
                }
            }
        }
        offset = content_start;
    }
    None
}

/// 解析 `//host[:port][/database][;databaseName=...][?params]` 形式的通用 JDBC URL。
fn parse_authority_jdbc_url(driver: &str, rest: &str) -> Option<JdbcEndpoint> {
    let rest = rest.strip_prefix("//")?;
    let authority = rest.split(['/', ';', '?']).next()?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host_port = host_port.split(',').next().unwrap_or(host_port);
    // `address=(host=…)(password=…)`：MySQL 驱动认，这里不拆，也不能把里面的密码当成主机名。
    let (host, port) = split_host_port(host_port).filter(|(host, _)| !host.contains('('))?;
    let database = rest
        .split('/')
        .nth(1)
        .and_then(|value| value.split(['?', ';']).next())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            rest.split(';').find_map(|part| {
                strip_prefix_ignore_ascii_case(part.trim(), "databaseName=")
                    .or_else(|| strip_prefix_ignore_ascii_case(part.trim(), "database="))
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
        });
    let mut options = Vec::new();
    if let Some((_, query)) = rest.split_once('?') {
        for pair in query.split('&') {
            push_jdbc_option(&mut options, pair);
        }
    }
    if driver == "sqlServer" {
        for part in rest.split(';').skip(1) {
            push_jdbc_option(&mut options, part);
        }
    }
    Some(JdbcEndpoint {
        driver: driver.to_owned(),
        host: Some(host),
        port,
        database,
        options,
    })
}

fn push_jdbc_option(options: &mut Vec<(String, String)>, pair: &str) {
    let pair = pair.trim();
    if pair.is_empty() {
        return;
    }
    let Some((key, value)) = pair.split_once('=') else {
        return;
    };
    let key = percent_decode(key.trim());
    let value = percent_decode(value.trim());
    if key.is_empty()
        || key.len() > 256
        || value.len() > 16_384
        || key.contains('\0')
        || value.contains('\0')
        || options.len() >= 64
    {
        return;
    }
    let lower = key.to_ascii_lowercase();
    let sensitive = ["password", "passwd", "pwd", "token", "secret", "credential"]
        .iter()
        .any(|needle| lower.contains(needle));
    let identity = matches!(
        lower.as_str(),
        "user" | "username" | "database" | "databasename"
    );
    if sensitive || identity {
        return;
    }
    if options
        .iter()
        .any(|(existing, _)| existing.eq_ignore_ascii_case(&key))
    {
        return;
    }
    options.push((key, value));
}

/// 只保留宿主数据源认识的连接参数。
///
/// JDBC URL 里的 `useSSL`、`serverTimezone`、`characterEncoding` 等是 JDBC 驱动自己的参数，
/// 宿主把它们当成数据库会话变量执行（MySQL 会 `SET SESSION useSSL = ...`），
/// 连接会直接失败，所以原生驱动只保留白名单内的连接选项。
fn host_safe_options(driver: &str, options: Vec<(String, String)>) -> Vec<(String, String)> {
    if driver.eq_ignore_ascii_case("jdbc") {
        return options;
    }
    const COMMON: &[&str] = &["statement_cache_capacity", "connect_timeout"];
    const ALLOWED: &[&str] = &["application_name", "timezone", "charset", "collation"];
    options
        .into_iter()
        .map(|(key, value)| {
            // 不写 schema 的表名在 `currentSchema` 里找，宿主的叫法是 `search_path`。
            if driver == "postgres" && key.eq_ignore_ascii_case("currentSchema") {
                ("search_path".to_owned(), value)
            } else {
                (key, value)
            }
        })
        .filter(|(key, _)| {
            let name = key.trim().replace('-', "_").to_ascii_lowercase();
            COMMON.contains(&name.as_str())
                || ALLOWED.contains(&name.as_str())
                // SQLite 的 mode 是 PRAGMA，宿主按 PRAGMA 下发，其他驱动不能放行。
                || (driver.eq_ignore_ascii_case("sqlite") && name == "mode")
                || (driver == "postgres" && name == "search_path")
        })
        .collect()
}

/// 配置要求加密连接时，给宿主一个写明加密方式的 URL；宿主只从 URL 里读这个设置，不给就是“能加密就加密，
/// 不行就明文，也不验证证书”。
///
/// URL 由拆开的各部分重新拼成，不含用户名和密码；加密方式本来就算在数据源 id 里。
fn tls_url(endpoint: &JdbcEndpoint) -> Option<String> {
    let option = |name: &str| {
        endpoint
            .options
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.to_ascii_lowercase().replace('-', "_"))
    };
    let on = |name: &str| option(name).is_some_and(|value| value.is_empty() || value == "true");
    let explicit = option("sslmode").and_then(|mode| {
        Some(match mode.as_str() {
            "require" | "required" | "trust" => "require",
            "verify_ca" => "verify-ca",
            "verify_full" | "verify_identity" => "verify-full",
            _ => return None,
        })
    });
    let (scheme, mode) = match endpoint.driver.as_str() {
        // 驱动的规则：只写 `useSSL=true` 时连不上加密还可以退回明文。
        "mysql" => (
            "mysql",
            match option("sslmode") {
                Some(_) => explicit,
                None if on("useSSL") && on("verifyServerCertificate") => Some("verify-ca"),
                None if on("requireSSL") && option("useSSL").as_deref() != Some("false") => {
                    Some("require")
                }
                None => None,
            },
        ),
        "postgres" => (
            "postgresql",
            match option("sslmode") {
                Some(_) => explicit,
                None if !on("ssl") => None,
                None if option("sslfactory")
                    .is_some_and(|factory| factory.ends_with("nonvalidatingfactory")) =>
                {
                    Some("require")
                }
                None => Some("verify-full"),
            },
        ),
        "sqlServer" => (
            "sqlserver",
            (option("encrypt").is_some_and(|value| value == "true" || value == "strict")
                && !on("trustServerCertificate"))
            .then_some("verify-full"),
        ),
        "clickhouse" => (
            "clickhouse",
            on("ssl").then(|| match option("sslmode").as_deref() {
                Some("none") => "require",
                _ => "verify-full",
            }),
        ),
        _ => return None,
    };
    let mode = mode?;
    let host = endpoint.host.as_deref()?;
    let mut url = format!("jdbc:{scheme}://");
    if host.contains(':') {
        url.push_str(&format!("[{host}]"));
    } else {
        url.push_str(&percent_encode(host));
    }
    if let Some(port) = endpoint.port {
        url.push_str(&format!(":{port}"));
    }
    let database = endpoint.database.as_deref().unwrap_or("");
    url.push_str(&format!("/{}?sslmode={mode}", percent_encode(database)));
    if let Some((_, file)) = endpoint
        .options
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("sslrootcert"))
    {
        url.push_str(&format!("&sslrootcert={}", percent_encode(file)));
    }
    Some(url)
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn split_host_port(endpoint: &str) -> Option<(String, Option<u16>)> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() {
        return None;
    }
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host.to_owned(), None));
        }
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host.to_owned(), Some(port)));
    }
    if let Some((host, port_str)) = endpoint.rsplit_once(':') {
        if host.is_empty() {
            return None;
        }
        // `root:密码/…` 的 `/` 没转义时，冒号后面是密码的开头，不是端口。
        return Some((host.to_owned(), Some(port_str.parse().ok()?)));
    }
    Some((endpoint.to_owned(), None))
}

/// 解析 Java properties 的键值：键和值之间是 `=`、`:` 或空白，反斜杠转义，行尾的反斜杠接下一行。
fn parse_properties(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let mut line = line.trim().to_owned();
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        // 行尾是奇数个反斜杠才是续行，偶数个是写了反斜杠本身。
        while (line.len() - line.trim_end_matches('\\').len()) % 2 == 1 {
            line.pop();
            match lines.next() {
                Some(next) => line.push_str(next.trim()),
                None => break,
            }
        }
        let mut escaped = false;
        let end = line
            .find(|c: char| {
                let separator = !escaped && (matches!(c, '=' | ':') || c.is_whitespace());
                escaped = c == '\\' && !escaped;
                separator
            })
            .unwrap_or(line.len());
        let key = unescape_property(&line[..end]).to_ascii_lowercase();
        let value = line[end..].trim_start();
        let value = value.strip_prefix(['=', ':']).unwrap_or(value).trim_start();
        if !key.is_empty() {
            out.insert(key, unescape_property(value));
        }
    }
    out
}

fn unescape_property(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let digits = chars.as_str().get(..4).unwrap_or("");
                let code = u32::from_str_radix(digits, 16).ok();
                if let Some(ch) = code.and_then(char::from_u32) {
                    out.push(ch);
                    chars = chars.as_str()[4..].chars();
                } else {
                    out.push_str("\\u");
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// 解析简单 TOML 节和键值。
fn parse_toml(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = strip_comment_outside_quotes(raw_line, false).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = unquote_yaml_scalar(key.trim()).to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let full = if section.is_empty() {
            key
        } else {
            format!("{section}.{key}")
        };
        let value = value.trim();
        let value = if value.starts_with('[') && value.ends_with(']') {
            value[1..value.len() - 1]
                .split(',')
                .map(|part| unquote_yaml_scalar(part.trim()))
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(",")
        } else {
            unquote_yaml_scalar(value)
        };
        out.insert(full, value);
    }
    out
}

/// 解析多文档 YAML，`---` 分隔的文档分别保留，避免后面的生产配置覆盖前值。
fn parse_yaml_documents(text: &str) -> Vec<BTreeMap<String, String>> {
    let mut documents = Vec::new();
    let mut current = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent == 0
            && (trimmed == "---"
                || trimmed.starts_with("--- ")
                || trimmed == "..."
                || trimmed.starts_with("... "))
        {
            if !current.is_empty() {
                documents.push(parse_yaml_document(&current));
                current.clear();
            }
            continue;
        }
        current.push(line);
    }
    if !current.is_empty() || documents.is_empty() {
        documents.push(parse_yaml_document(&current));
    }
    documents
}

/// 按缩进读一段 YAML：键用点连起来，列表里的一项是 `list[0].url`，一行一个值的列表用逗号连起来。
fn parse_yaml_document(lines: &[&str]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::<String, String>::new();
    // 缩进、完整的键、是不是列表里的一项（缩进是 `-` 的位置）。
    let mut stack = Vec::<(usize, String, bool)>::new();
    let mut counts = BTreeMap::<String, usize>::new();
    // 最后一个值的缩进和键：更深的行不是键时，是它换行写的部分；`|`、`>` 下面的全是。
    let mut last = (usize::MAX, String::new());
    let mut block = false;
    'lines: for line in lines {
        let raw = line.trim_end();
        let mut text = raw.trim_start();
        let mut indent = raw.len() - text.len();
        block &= text.is_empty() || indent > last.0;
        while let Some(rest) = yaml_item(text).filter(|_| !block) {
            // 上一项到此为止；列表可以和它的键对齐，键要留着。
            while stack
                .last()
                .is_some_and(|(level, _, item)| *level > indent || (*level == indent && *item))
            {
                stack.pop();
            }
            let list = stack.last().map_or("", |(_, path, _)| path.as_str());
            let list = list.to_owned();
            let content = rest.trim_start();
            let nested = content.is_empty() || content.starts_with('#');
            let nested = nested || yaml_item(content).is_some();
            let flow = content.starts_with(['{', '[']);
            if !nested && (flow || split_yaml_key_value(content).is_none()) {
                let value = yaml_scalar(content);
                block = value.is_none();
                last = (indent, list.clone());
                let value = value.unwrap_or_default();
                let values = out.entry(list).or_default();
                if !values.is_empty() && !value.is_empty() {
                    values.push(',');
                }
                values.push_str(&value);
                continue 'lines;
            }
            let count = counts.entry(list.clone()).or_default();
            stack.push((indent, format!("{list}[{count}]"), true));
            *count += 1;
            indent += text.len() - content.len();
            text = content;
        }
        if text.is_empty() || (text.starts_with('#') && !block) {
            continue;
        }
        let Some((key, value)) = split_yaml_key_value(text).filter(|_| !block) else {
            if indent > last.0
                && let Some(value) = out.get_mut(&last.1)
            {
                if !value.is_empty() {
                    value.push(' ');
                }
                let more = yaml_scalar(text).filter(|_| !block);
                value.push_str(more.as_deref().unwrap_or(text));
            }
            continue;
        };
        let key = unquote_yaml_scalar(key.trim()).to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(level, ..)| *level >= indent) {
            stack.pop();
        }
        let path = match stack.last() {
            Some((_, parent, _)) => {
                // 下面还有键，就不是空值。
                out.remove(parent);
                format!("{parent}.{key}")
            }
            None => key,
        };
        let value = yaml_scalar(value);
        block = value.is_none();
        let value = value.unwrap_or_default();
        if value.is_empty() {
            stack.push((indent, path.clone(), false));
        }
        last = (indent, path.clone());
        // 空值也要记下来：开发配置里的 `password:` 要盖掉公共配置里的密码。
        out.insert(path, value);
    }
    out
}

/// 列表里的一项 `- …`，返回后面的内容。
fn yaml_item(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
}

/// 一个值去掉注释和引号之后的样子；`|`、`>` 表示写在后面几行，返回 `None`。
fn yaml_scalar(text: &str) -> Option<String> {
    let text = strip_comment_outside_quotes(text, true).trim();
    // `&名字` 是给别处引用的记号，不是值。
    let text = text.strip_prefix('&').map_or(text, |anchored| {
        let value = anchored.split_once(char::is_whitespace);
        value.map_or("", |(_, value)| value.trim())
    });
    let indicator = |c: char| matches!(c, '+' | '-' | '1'..='9');
    let header = text.strip_prefix(['|', '>']);
    if header.is_some_and(|rest| rest.chars().all(indicator)) {
        return None;
    }
    Some(match text {
        "~" | "null" | "Null" | "NULL" => String::new(),
        // 引用的内容不去找，当成没有值的变量：不会当密码发出去，激活的环境也按说不清处理。
        _ if text.starts_with('*') => format!("${{{text}}}"),
        _ => unquote_yaml_scalar(text),
    })
}

fn split_yaml_key_value(line: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    for (index, ch) in line.char_indices() {
        match quote {
            Some(expected) if ch == expected => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == ':' => {
                let value = &line[index + 1..];
                // `jdbc:mysql://…` 的冒号后面没有空白，是值的一部分。
                if value.is_empty() || value.starts_with(char::is_whitespace) {
                    return Some((&line[..index], value));
                }
            }
            None => {}
        }
    }
    None
}

fn strip_comment_outside_quotes(value: &str, require_whitespace: bool) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut previous_whitespace = true;
    for (index, ch) in value.char_indices() {
        if let Some(expected) = quote {
            if expected == '"' {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == expected {
                    quote = None;
                }
            } else if ch == expected {
                quote = None;
            }
            previous_whitespace = false;
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                previous_whitespace = false;
            }
            '#' if !require_whitespace || previous_whitespace => return &value[..index],
            _ => previous_whitespace = ch.is_whitespace(),
        }
    }
    value
}

fn unquote_yaml_scalar(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return unescape_double_quoted(&value[1..value.len() - 1]);
    }
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        return value[1..value.len() - 1].replace("''", "'");
    }
    value.to_owned()
}

fn unescape_double_quoted(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 从配置路径提取文件名，兼容正反斜杠分隔符。
fn config_file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// 同一个配置文件的数据源 id 的共同前缀；0.3.9 及以前直接用它作 id。
fn source_id_prefix(path: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("mybatisx-sql-{hash:016x}")
}

/// 数据源 id：配置路径加上连接目标的 SHA-256，不含密码。
///
/// 宿主按 id 保存密码。驱动、地址、端口、库、用户或任何连接参数（包括加密方式，也包括不会下发给宿主的）
/// 变了就换一个 id，旧密码不会发给新的目标。
fn source_id(path: &str, endpoint: &JdbcEndpoint, user: Option<&str>) -> String {
    let mut options = endpoint.options.clone();
    options.sort();
    let target = json!([
        endpoint.driver,
        endpoint.host,
        endpoint.port,
        endpoint.database,
        user,
        options,
    ]);
    format!(
        "{}-{}",
        source_id_prefix(path),
        sha256_hex(&target.to_string())
    )
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 删除同一个配置文件以前的数据源，连同宿主保存的密码。
fn remove_replaced_sources(host: &impl SourceHost, config: &SqlConfig) -> Result<(), Error> {
    let id = &config.source.id;
    let Some((prefix, _)) = id.rsplit_once('-') else {
        return Ok(());
    };
    for old in host.owned_sources()? {
        let same_file = old
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'));
        if same_file && old != *id {
            match host.remove(&old) {
                // 另一个窗口已经删掉了。
                Ok(()) | Err(Error::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// 连接时用到的宿主数据源接口；测试里换成按 id 保存密码的假宿主。
trait SourceHost {
    fn owned_sources(&self) -> Result<Vec<String>, Error>;
    fn upsert(&self, config: &SqlConfig) -> Result<(), Error>;
    fn remove(&self, id: &str) -> Result<(), Error>;
    fn set_credential(&self, id: &str, password: &str) -> Result<(), Error>;
    /// 上次用 `set_credential` 存的是不是这个密码。之后用户可能在 IDE 里填了别的，宿主不会告诉我们。
    fn gave_credential(&self, id: &str, password: &str) -> bool;
    fn connect(&self, id: &str) -> Result<(), Error>;
    fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error>;
    /// 按 `source` 建的数据源连着时，它在宿主里的 id。
    fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error>;
}

impl SourceHost for openidea_plugin::Project {
    fn owned_sources(&self) -> Result<Vec<String>, Error> {
        self.data_sources()
    }
    fn upsert(&self, config: &SqlConfig) -> Result<(), Error> {
        upsert_config_source(self, config)
    }
    fn remove(&self, id: &str) -> Result<(), Error> {
        let _ = host::storage::delete(&credential_key(self, id));
        self.remove_data_source(id)
    }
    fn set_credential(&self, id: &str, password: &str) -> Result<(), Error> {
        self.set_data_source_credential(id, password)?;
        let _ = host::storage::set(&credential_key(self, id), &credential_note(id, password));
        Ok(())
    }
    fn gave_credential(&self, id: &str, password: &str) -> bool {
        let note = host::storage::get(&credential_key(self, id));
        note.is_ok_and(|note| note == Some(credential_note(id, password)))
    }
    fn connect(&self, id: &str) -> Result<(), Error> {
        self.connect_data_source(id)
    }
    fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
        self.connected_data_sources()
    }
    fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error> {
        crate::project::live_source(self, source)
    }
}

/// 插件的存储不分项目，两个项目的同一个数据源 id 也可能一样。
fn credential_key(project: &openidea_plugin::Project, id: &str) -> String {
    let root = project.root().unwrap_or_default();
    format!("credential:{}", sha256_hex(&format!("{root}\n{id}")))
}

/// 只记摘要的 4 位：看得出密码变没变，推不出密码。
fn credential_note(id: &str, password: &str) -> String {
    sha256_hex(&format!("{id}\n{password}"))[..4].to_owned()
}

/// 配置里的密码，和上次存进宿主的一样时是 `None`：不能盖掉用户后来在 IDE 里填的。
fn new_password<'a>(
    host: &impl SourceHost,
    config: &'a SqlConfig,
) -> Result<Option<&'a str>, Error> {
    let id = &config.source.id;
    let Some(password) = config.password.as_deref() else {
        return Ok(None);
    };
    // 数据源被删掉时，宿主存的密码也一起没了。
    let kept = host.gave_credential(id, password) && host.owned_sources()?.contains(id);
    Ok((!kept).then_some(password))
}

/// 在配置的数据源上查询；出错时带上通知的标题。
///
/// 已经连着的直接用：重新连接会打开 Database 窗口，还会关掉这个数据源开着的查询控制台。
fn query_config(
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

/// 出错是因为连接断了，不是 SQL 有问题。等到超时的不算，重来只会再等一遍。
fn connection_is_gone(error: &Error) -> bool {
    match error {
        Error::Failed(message) => !message.contains("timed out"),
        // 刚查到它连着，用的时候已经断开。
        Error::Invalid(message) => message.starts_with("Connect the data source"),
        // `[1045] Access denied…`：连接池要补新连接，密码已经不对了。没有权限的报错不带错误码。
        Error::Denied(message) => message.starts_with('['),
        _ => false,
    }
}

/// 将配置写入宿主安全数据源并连接，密码不会进入日志或普通配置字段。
fn connect_config(host: &impl SourceHost, config: &SqlConfig) -> Result<String, Error> {
    let mut password = new_password(host, config)?;
    remove_replaced_sources(host, config)?;
    // 某些宿主版本在刚重建数据源后首次连接只刷新数据库树，认不出来时再连接一次即可完成握手。
    for _ in 0..2 {
        // 每次连接都同步插件数据源，用户从数据库工具窗口删除或停用后可以自动恢复。
        host.upsert(config)?;
        // 只存一次：第一次连接时用户可能已经在 IDE 里填了对的。
        if let Some(password) = password.take() {
            host.set_credential(&config.source.id, password)?;
        }
        // upsert 会让宿主断开旧连接；在同步完成后再拍快照，避免把已存在的插件连接错误排除。
        let before = host.connected()?;
        // 连接失败不重试：密码错了再试一次，账号可能被锁。
        host.connect(&config.source.id)?;
        let after = host.connected()?;
        if let Some(source_id) = match_connected_source(&before, &after, config) {
            return Ok(source_id);
        }
    }
    Err(Error::Invalid(tr!(
        "已连接插件数据源，但无法确认当前窗口中的宿主连接 ID：{}；为避免误用其他数据源，已停止执行",
        "Connected, but the connection could not be identified in this window: {}. Stopped so that no other data source is used by mistake",
        config.source.name
    )))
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

fn find_source(
    project: &openidea_plugin::Project,
    source_id: &str,
) -> Result<crate::project::SourceChoice, Error> {
    crate::project::data_source_choices(project)
        .into_iter()
        // 页面还拿着旧 id 时，数据源可能已经连上、换成了宿主的 id，按名称找。
        .find(|choice| {
            choice.source.source_id == source_id
                || source_id.strip_prefix(CONFIG_ID_PREFIX) == Some(&choice.source.name)
        })
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))
}

/// 没连接时，插件自己建的数据源直接连上；别的只能由用户连接。
fn ensure_connected(
    ctx: &Invocation,
    choice: &crate::project::SourceChoice,
) -> Result<String, Error> {
    if choice.connected {
        Ok(choice.source.source_id.clone())
    } else if choice.source.name.starts_with(SOURCE_NAME_PREFIX) {
        connect_by_name(ctx, &choice.source.name)
    } else {
        Err(Error::Invalid(tr!(
            "数据源「{}」还没连接，请先在 Database 工具窗口连接",
            "The data source \"{}\" is not connected. Connect it in the Database tool window first",
            choice.source.name
        )))
    }
}

/// 配置文件里的数据源还没在宿主登记，没有连接 id，用名称代替。
const CONFIG_ID_PREFIX: &str = "config:";

/// 项目配置文件里的数据源（不含生产配置），dev 在前。
///
/// 一起给出连接目标的 id，用来认出连着的是不是配置里现在写的那个。
pub fn config_sources(project: &openidea_plugin::Project) -> Vec<(String, ConnectedDataSource)> {
    discover_configs(project)
        .unwrap_or_default()
        .into_iter()
        .map(|config| {
            let source = ConnectedDataSource {
                source_id: format!("{CONFIG_ID_PREFIX}{}", config.source.name),
                name: config.source.name,
                driver: config.source.driver,
                database: config.source.database,
            };
            (config.source.id, source)
        })
        .collect()
}

/// 连接插件自己建的数据源，返回宿主的连接 id。
///
/// 宿主只让插件连接它自己建的数据源；按名称找回对应的配置，和运行 SQL 用同一条路径（生产配置已排除）。
pub fn connect_by_name(ctx: &Invocation, name: &str) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let configs = discover_configs(&project)?;
    let mut matches = configs.iter().filter(|c| c.source.name == name);
    match (matches.next(), matches.next()) {
        (Some(config), None) => connect_config(&project, config),
        _ => Err(Error::Invalid(tr!(
            "找不到数据源「{name}」对应的配置文件，请在 Database 工具窗口里连接它",
            "No configuration file was found for the data source \"{name}\". Connect it in the Database tool window"
        ))),
    }
}

/// 同步插件数据源；宿主数据源文件只由宿主维护，插件不直接改写。
fn upsert_config_source(
    project: &openidea_plugin::Project,
    config: &SqlConfig,
) -> Result<(), Error> {
    project.upsert_data_source(&config.source).map_err(|error| {
        if is_empty_sources_table_error(&error) {
            Error::Invalid(
                tr!("检测到 .openidea/data-sources.toml 中存在空的 data-source = []，宿主拒绝写入插件数据源。请在数据库工具窗口重建或修复项目数据源后重试；插件不会直接改写该文件。", ".openidea/data-sources.toml has an empty data-source = [], so the data source could not be added. Repair the project's data sources in the Database tool window and try again. The plugin never edits that file itself."),
            )
        } else {
            error
        }
    })
}

/// 判断错误是否为 OpenIDEA 拒绝 `data-source = []` 空数组格式的校验失败。
fn is_empty_sources_table_error(error: &Error) -> bool {
    error
        .to_string()
        .contains("plugin sources require [[data-source]] tables")
}

/// 只匹配本次连接新增且带插件前缀的数据源，避免误用用户已有的同名连接。
fn match_connected_source(
    before: &[ConnectedDataSource],
    after: &[ConnectedDataSource],
    config: &SqlConfig,
) -> Option<String> {
    if !config.source.name.starts_with(SOURCE_NAME_PREFIX) {
        return None;
    }
    let before_ids: BTreeSet<&str> = before
        .iter()
        .map(|source| source.source_id.as_str())
        .collect();
    let matches: Vec<_> = after
        .iter()
        .filter(|source| {
            !before_ids.contains(source.source_id.as_str())
                && source.name == config.source.name
                && source.driver.eq_ignore_ascii_case(&config.source.driver)
                && source.database == config.source.database
        })
        .collect();
    (matches.len() == 1).then(|| matches[0].source_id.clone())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{ConnectedDataSource, Error, PluginDataSource};
    use serde_json::{Value, json};

    use super::{
        SourceHost, SqlConfig, SqlParamSpec, SqlParamType, collect_statement_params,
        collect_test_names_with_locals, config_file_name, connect_config,
        disambiguate_source_names, discover_configs, ensure_readonly_query, ensure_safe_statement,
        expand_placeholders, form_parameters, is_empty_sources_table_error, match_connected_source,
        parse_config, parse_jdbc_url, parse_properties, parse_toml, parse_yaml_documents,
        profile_expression_contains_production, query_config, source_id_prefix,
        statement_sql_preview,
    };
    use crate::sql_preview::{SqlDialect, render_with_mapper, render_with_mapper_for_dialect};
    use crate::syntax::xml::parse_mapper;

    #[test]
    fn parameter_types_come_from_the_mapper_method() {
        let mock = MockHost::install();
        mock.add_file("/project/a/Req.java", "package a;\npublic class Req {\n  private String name;\n  private Integer orgId;\n  private Boolean isPublic;\n  private List<Integer> viewAc;\n}");
        mock.add_file("/project/a/BoardMapper.java", "package a;\npublic interface BoardMapper {\n  List<B> page(@Param(\"req\") Req req, @Param(\"userId\") Long userId);\n  B one(Long key);\n}");
        mock.add_file(
            "/project/src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
        );
        mock.add_file("/project/B.xml", "<mapper namespace=\"a.BoardMapper\">\n<select id=\"page\">select 1 where u = #{userId}\n<if test=\"req.name != null\">and n = #{req.name}</if>\n<if test=\"req.isPublic != null\">and p = #{req.isPublic}</if> and o = #{req.orgId}\n<foreach collection=\"req.viewAc\" item=\"i\">#{i}</foreach></select>\n<select id=\"one\">select 1 where id = #{id}</select></mapper>");
        let ctx = mock.invocation();
        let page = super::prepare(&ctx, "/project/B.xml", "page").unwrap();
        assert_eq!(
            page.types(),
            [
                ("req.isPublic", "boolean"),
                ("req.name", "string"),
                ("req.orgId", "number"),
                ("req.viewAc", "array"),
                ("userId", "number"),
            ]
        );
        let one = super::prepare(&ctx, "/project/B.xml", "one").unwrap();
        assert_eq!(one.types(), [("id", "number")]);
        // 留空一律是 NULL，不管选了什么类型。
        let blank = |kind: &str| json!({"id": {"type": kind, "value": " "}});
        for kind in ["string", "number", "array"] {
            assert_eq!(
                form_parameters(&one.params, &blank(kind)).unwrap(),
                json!({"id": null})
            );
        }
    }

    #[test]
    fn parses_spring_properties() {
        let values = parse_properties(
            "spring.datasource.url=jdbc:mysql://127.0.0.1:3306/app\nspring.datasource.username=dev",
        );
        assert_eq!(values["spring.datasource.username"], "dev");
    }

    #[test]
    fn parses_nested_yaml() {
        let documents = parse_yaml_documents(
            "spring:\n  datasource:\n    url: jdbc:postgresql://localhost:5432/app",
        );
        let values = &documents[0];
        assert_eq!(
            values["spring.datasource.url"],
            "jdbc:postgresql://localhost:5432/app"
        );
    }

    #[test]
    fn parses_jdbc_host_and_database() {
        let parsed = parse_jdbc_url("jdbc:mysql://localhost:3306/app?useSSL=false").unwrap();
        assert_eq!(parsed.driver, "mysql");
        assert_eq!(parsed.host.as_deref(), Some("localhost"));
        assert_eq!(parsed.port, Some(3306));
        assert_eq!(parsed.database.as_deref(), Some("app"));
        assert!(
            parsed
                .options
                .iter()
                .any(|(key, value)| key == "useSSL" && value == "false")
        );
    }

    #[test]
    fn parses_oracle_easy_connect_url() {
        let parsed = parse_jdbc_url("jdbc:oracle:thin:@//db.internal:1521/orclpdb").unwrap();
        assert_eq!(parsed.driver, "oracle");
        assert_eq!(parsed.host.as_deref(), Some("db.internal"));
        assert_eq!(parsed.port, Some(1521));
        assert_eq!(parsed.database.as_deref(), Some("orclpdb"));

        let with_creds =
            parse_jdbc_url("JDBC:ORACLE:THIN:scott/tiger@//10.0.0.8/svc?connectTimeout=5000")
                .unwrap();
        assert_eq!(with_creds.driver, "oracle");
        assert_eq!(with_creds.host.as_deref(), Some("10.0.0.8"));
        assert_eq!(with_creds.port, None);
        assert_eq!(with_creds.database.as_deref(), Some("svc"));
    }

    #[test]
    fn parses_oracle_sid_and_tns_urls() {
        let sid = parse_jdbc_url("jdbc:oracle:thin:@127.0.0.1:1521:orcl").unwrap();
        assert_eq!(sid.driver, "oracle");
        assert_eq!(sid.host.as_deref(), Some("127.0.0.1"));
        assert_eq!(sid.port, Some(1521));
        assert_eq!(sid.database.as_deref(), Some("orcl"));

        let slash = parse_jdbc_url("jdbc:oracle:oci:@127.0.0.1:1521/xe").unwrap();
        assert_eq!(slash.driver, "oracle");
        assert_eq!(slash.host.as_deref(), Some("127.0.0.1"));
        assert_eq!(slash.port, Some(1521));
        assert_eq!(slash.database.as_deref(), Some("xe"));

        let ipv6 = parse_jdbc_url("jdbc:oracle:thin:@[2001:db8::1]:1521:orcl").unwrap();
        assert_eq!(ipv6.host.as_deref(), Some("2001:db8::1"));
        assert_eq!(ipv6.port, Some(1521));
        assert_eq!(ipv6.database.as_deref(), Some("orcl"));

        let tns = parse_jdbc_url(
            "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST = ora.local)(PORT = 1522))(CONNECT_DATA=(SERVICE_NAME = sales)))",
        )
        .unwrap();
        assert_eq!(tns.driver, "oracle");
        assert_eq!(tns.host.as_deref(), Some("ora.local"));
        assert_eq!(tns.port, Some(1522));
        assert_eq!(tns.database.as_deref(), Some("sales"));
    }

    #[test]
    fn parses_sqlite_urls() {
        let unix = parse_jdbc_url("jdbc:sqlite:/path/app.db").unwrap();
        assert_eq!(unix.driver, "sqlite");
        assert_eq!(unix.host, None);
        assert_eq!(unix.port, None);
        assert_eq!(unix.database.as_deref(), Some("/path/app.db"));

        let relative = parse_jdbc_url("jdbc:sqlite:./data/app.db").unwrap();
        assert_eq!(relative.database.as_deref(), Some("./data/app.db"));

        let triple_slash = parse_jdbc_url("jdbc:sqlite:///var/lib/app.db").unwrap();
        assert_eq!(triple_slash.database.as_deref(), Some("/var/lib/app.db"));

        let uri = parse_jdbc_url("jdbc:sqlite:file:/tmp/app.db?mode=ro").unwrap();
        assert_eq!(uri.database.as_deref(), Some("/tmp/app.db"));

        let memory = parse_jdbc_url("jdbc:sqlite::memory:").unwrap();
        assert_eq!(memory.database.as_deref(), Some(":memory:"));

        let windows = parse_jdbc_url("jdbc:sqlite:C:/data/app.db").unwrap();
        assert_eq!(windows.database.as_deref(), Some("C:/data/app.db"));

        assert!(parse_jdbc_url("jdbc:sqlite:").is_none());
    }

    #[test]
    fn parses_oracle_and_sqlite_spring_configs() {
        let oracle = parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:oracle:thin:@//ora.dev:1521/orclpdb?connectTimeout=5000\n    username: app\n",
        )
        .unwrap();
        assert_eq!(oracle.source.driver, "oracle");
        assert_eq!(oracle.source.host.as_deref(), Some("ora.dev"));
        assert_eq!(oracle.source.port, Some(1521));
        assert_eq!(oracle.source.database.as_deref(), Some("orclpdb"));
        assert_eq!(oracle.source.user.as_deref(), Some("app"));
        // JDBC 专有参数不能透传给原生驱动，宿主会把它们当会话变量执行。
        assert!(oracle.source.options.is_empty());

        let sqlite = parse_config(
            "src/main/resources/application-local.properties",
            "spring.datasource.url=jdbc:sqlite:/tmp/local.db?mode=ro\n",
        )
        .unwrap();
        assert_eq!(sqlite.source.driver, "sqlite");
        assert_eq!(sqlite.source.host, None);
        assert_eq!(sqlite.source.port, None);
        assert_eq!(sqlite.source.database.as_deref(), Some("/tmp/local.db"));
        assert_eq!(sqlite.source.options, vec![("mode".into(), "ro".into())]);
    }

    #[test]
    fn rejects_raw_dollar_interpolation_in_select_and_included_fragments() {
        let direct_xml = "<mapper namespace=\"demo.M\"><select id=\"x\">${sql}</select></mapper>";
        let direct_mapper = parse_mapper(direct_xml).unwrap();
        assert!(
            ensure_safe_statement(
                direct_xml,
                &direct_mapper,
                direct_mapper.statement("x").unwrap()
            )
            .is_err()
        );

        let include_xml = r#"<mapper namespace="demo.M">
            <sql id="orderPart">ORDER BY ${col}</sql>
            <select id="list">SELECT * FROM users <include refid="orderPart"/></select>
        </mapper>"#;
        let include_mapper = parse_mapper(include_xml).unwrap();
        assert!(
            ensure_safe_statement(
                include_xml,
                &include_mapper,
                include_mapper.statement("list").unwrap()
            )
            .is_err()
        );

        let commented_xml = r#"<mapper namespace="demo.M">
            <select id="ok"><!-- ${ignored} -->SELECT * FROM users WHERE id = #{id}</select>
        </mapper>"#;
        let commented_mapper = parse_mapper(commented_xml).unwrap();
        assert!(
            ensure_safe_statement(
                commented_xml,
                &commented_mapper,
                commented_mapper.statement("ok").unwrap()
            )
            .is_ok()
        );
    }

    #[test]
    fn allows_valid_single_readonly_queries() {
        for sql in [
            "SELECT * FROM users WHERE id = 1",
            "SELECT * FROM users WHERE id = 1;",
            "/* comment */ SELECT id, REPLACE(name, 'a', 'b'), TRUNCATE(score, 2) FROM users ORDER BY id DESC",
            "WITH active AS (SELECT id FROM users WHERE status = 'DELETE FROM users; DROP TABLE x') SELECT * FROM active",
            "(SELECT id FROM a) UNION ALL (SELECT id FROM b)",
            "SELECT CAST(name AS CHAR CHARACTER SET utf8mb4) FROM users",
            "SELECT 1 -- comment ; DELETE FROM users",
            "SELECT 1 /* comment ; DELETE FROM users */",
        ] {
            assert!(
                ensure_readonly_query(sql, SqlDialect::Standard).is_ok(),
                "unexpected error for: {sql}"
            );
        }

        for (dialect, sql) in [
            (SqlDialect::MySql, "SELECT 1 # ; DROP TABLE users"),
            (SqlDialect::MySql, "SELECT 1 -- comment ; DROP TABLE users"),
            (
                SqlDialect::Postgres,
                "SELECT u.id, u.delete, \"update\" FROM users u WHERE u.note = $$DELETE FROM users$$",
            ),
            (
                SqlDialect::Postgres,
                "SELECT $tag$; DROP TABLE users --$tag$",
            ),
            (
                SqlDialect::Postgres,
                "SELECT 1 /* /* */ ; DELETE FROM users -- */",
            ),
            (SqlDialect::Postgres, "SELECT 1 --; DROP TABLE users"),
            (
                SqlDialect::SqlServer,
                "SELECT 1 /* /* */ ; DELETE FROM users -- */",
            ),
            (
                SqlDialect::SqlServer,
                "SELECT [a]]; DROP TABLE users --] FROM t",
            ),
            (
                SqlDialect::ClickHouse,
                "SELECT 1 /* /* */ ; DELETE FROM users -- */",
            ),
            (
                SqlDialect::ClickHouse,
                "SELECT $tag$; DROP TABLE users --$tag$",
            ),
            (SqlDialect::ClickHouse, "SELECT 1 // ; DROP TABLE users"),
            (SqlDialect::ClickHouse, "SELECT 1 # ; DROP TABLE users"),
            (
                SqlDialect::Oracle,
                "SELECT q'[; DROP TABLE users --]' FROM dual",
            ),
            (SqlDialect::Sqlite, "SELECT [a;b] FROM t"),
            (SqlDialect::Sqlite, "SELECT 1 --; DROP TABLE users"),
        ] {
            assert!(
                ensure_readonly_query(sql, dialect).is_ok(),
                "unexpected error for {dialect:?}: {sql}"
            );
        }
    }

    #[test]
    fn rejects_write_multistatement_locking_and_bypass_queries() {
        for sql in [
            "DELETE FROM users",
            "UPDATE users SET active = 0",
            "INSERT INTO users (id) VALUES (1)",
            "DROP TABLE users",
            "TRUNCATE TABLE users",
            "REPLACE INTO users (id) VALUES (1)",
            "PRAGMA writable_schema = ON",
            "CALL clean_users()",
            "EXPLAIN ANALYZE DELETE FROM users",
            "SELECT 1; DELETE FROM users",
            "SELECT 1; ;",
            "WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d",
            "WITH x AS (SELECT 1) UPDATE users SET active = 0",
            "SELECT * INTO backup_users FROM users",
            "SELECT * FROM users INTO OUTFILE '/tmp/out.txt'",
            "SELECT * FROM users WHERE id = 1 FOR UPDATE",
            "SELECT * FROM users WHERE id = 1 FOR SHARE",
            "SELECT * FROM users WHERE id = 1 LOCK IN SHARE MODE",
            "SELECT 'abc\\'; DELETE FROM users -- '",
            "SELECT $$; DROP TABLE users --$$",
            "SELECT 1 /* /* */ ; DROP TABLE users -- */",
            "SELECT 'unterminated",
            "/* unterminated SELECT 1",
        ] {
            assert!(
                ensure_readonly_query(sql, SqlDialect::Standard).is_err(),
                "expected Standard rejection for: {sql}"
            );
        }

        for (dialect, sql) in [
            (SqlDialect::MySql, "/*!50000 DELETE FROM users */"),
            (
                SqlDialect::MySql,
                "SELECT 1 /*!50000 ; DELETE FROM users */",
            ),
            (
                SqlDialect::MySql,
                "SELECT 1 /*M!100000 ; DELETE FROM users */",
            ),
            (SqlDialect::MySql, "SELECT 'x\\'' ; DROP TABLE users -- '"),
            (SqlDialect::MySql, "SELECT 1 --; DROP TABLE users"),
            (
                SqlDialect::MySql,
                "SELECT 1 /* /* */ ; DROP TABLE users -- */",
            ),
            (SqlDialect::MySql, "SELECT $tag$; DROP TABLE users; --$tag$"),
            (SqlDialect::MySql, "SELECT [a]]; DROP TABLE users --]"),
            (SqlDialect::Postgres, "SELECT 'a\\' ; DROP TABLE users -- '"),
            (SqlDialect::Postgres, "SELECT 1 # ; DROP TABLE users"),
            (SqlDialect::SqlServer, "SELECT 1 # ; DROP TABLE users"),
            (SqlDialect::SqlServer, "SELECT [a]]] ; DROP TABLE users --"),
            (SqlDialect::Sqlite, "SELECT [a]]; DROP TABLE users --]"),
            (SqlDialect::Sqlite, "SELECT 1 # ; DROP TABLE users"),
            (
                SqlDialect::Sqlite,
                "SELECT 1 /* /* */ ; DROP TABLE users -- */",
            ),
            (SqlDialect::Sqlite, "SELECT $$; DROP TABLE users --$$"),
            (SqlDialect::ClickHouse, "SELECT 1; DROP TABLE users"),
            (SqlDialect::ClickHouse, "SELECT [a]]; DROP TABLE users --]"),
        ] {
            assert!(
                ensure_readonly_query(sql, dialect).is_err(),
                "expected {dialect:?} rejection for: {sql}"
            );
        }
    }

    #[test]
    fn dialect_specific_parameter_escaping_blocks_quote_breakout() {
        let xml = r#"<mapper namespace="demo.M">
            <select id="findByName">SELECT * FROM users WHERE name = #{name}</select>
        </mapper>"#;
        let mapper = parse_mapper(xml).unwrap();
        let statement = mapper.statement("findByName").unwrap();
        let payload = r"x\' ; DROP TABLE users -- ";
        let params = json!({ "name": payload });

        let mysql =
            render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::MySql)
                .unwrap();
        assert_eq!(
            mysql,
            r"SELECT * FROM users WHERE name = 'x\\'' ; DROP TABLE users -- '"
        );
        assert!(ensure_readonly_query(&mysql, SqlDialect::MySql).is_ok());

        let postgres =
            render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::Postgres)
                .unwrap();
        assert_eq!(
            postgres,
            r"SELECT * FROM users WHERE name = E'x\\'' ; DROP TABLE users -- '"
        );
        assert!(ensure_readonly_query(&postgres, SqlDialect::Postgres).is_ok());

        let sqlite =
            render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::Sqlite)
                .unwrap();
        assert_eq!(
            sqlite,
            r"SELECT * FROM users WHERE name = 'x\'' ; DROP TABLE users -- '"
        );
        assert!(ensure_readonly_query(&sqlite, SqlDialect::Sqlite).is_ok());

        let clickhouse = render_with_mapper_for_dialect(
            xml,
            &mapper,
            statement,
            &params,
            SqlDialect::ClickHouse,
        )
        .unwrap();
        assert_eq!(
            clickhouse,
            r"SELECT * FROM users WHERE name = 'x\\'' ; DROP TABLE users -- '"
        );
        assert!(ensure_readonly_query(&clickhouse, SqlDialect::ClickHouse).is_ok());

        let sqlserver = render_with_mapper_for_dialect(
            xml,
            &mapper,
            statement,
            &json!({ "name": "x' ; DROP TABLE users -- " }),
            SqlDialect::SqlServer,
        )
        .unwrap();
        assert_eq!(
            sqlserver,
            "SELECT * FROM users WHERE name = N'x'' ; DROP TABLE users -- '"
        );
        assert!(ensure_readonly_query(&sqlserver, SqlDialect::SqlServer).is_ok());
    }

    #[test]
    fn collects_foreach_collection_as_array_and_excludes_loop_locals() {
        let xml = r#"<mapper namespace="demo.M">
            <sql id="idFilter">
                <if test="ids != null and ids.size() &gt; 0">
                    AND id IN
                    <foreach collection="ids" item="id" index="idx" open="(" separator="," close=")">
                        #{id}
                    </foreach>
                </if>
            </sql>
            <select id="findUsers">
                SELECT * FROM users
                <where>
                    <include refid="idFilter"/>
                    <if test="status != null and status != 'deleted'">
                        AND status = #{status}
                    </if>
                    <foreach collection="groups" item="group">
                        <foreach collection="group.tags" item="tag">
                            AND tag = #{tag}
                        </foreach>
                    </foreach>
                </where>
            </select>
        </mapper>"#;
        let mapper = parse_mapper(xml).unwrap();
        let statement = mapper.statement("findUsers").unwrap();
        let params = collect_statement_params(xml, &mapper, statement);
        assert_eq!(
            params,
            vec![
                SqlParamSpec {
                    name: "groups".into(),
                    default_type: SqlParamType::Array,
                },
                SqlParamSpec {
                    name: "ids".into(),
                    default_type: SqlParamType::Array,
                },
                SqlParamSpec {
                    name: "status".into(),
                    default_type: SqlParamType::String,
                },
            ]
        );
    }

    #[test]
    fn renders_foreach_query_from_array_form_parameter() {
        let xml = r#"<mapper namespace="demo.M">
            <select id="findByIds">
                SELECT * FROM users WHERE id IN
                <foreach collection="ids" item="id" open="(" separator="," close=")">
                    #{id}
                </foreach>
            </select>
        </mapper>"#;
        let mapper = parse_mapper(xml).unwrap();
        let statement = mapper.statement("findByIds").unwrap();
        let specs = collect_statement_params(xml, &mapper, statement);
        let fields = json!({
            "ids": { "type": "array", "value": "[1, 2, 3]" }
        });
        let params = form_parameters(&specs, &fields).unwrap();
        let sql = render_with_mapper(xml, &mapper, statement, &params).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM users WHERE id IN\n                (\n                    1\n                ,\n                    2\n                ,\n                    3\n                )"
        );
        assert!(ensure_readonly_query(&sql, SqlDialect::Standard).is_ok());
    }

    #[test]
    fn rejects_invalid_array_and_number_form_values() {
        let array_specs = vec![SqlParamSpec {
            name: "ids".into(),
            default_type: SqlParamType::Array,
        }];
        assert!(
            form_parameters(
                &array_specs,
                &json!({"ids": {"type": "array", "value": "123"}})
            )
            .is_err()
        );
        assert!(
            form_parameters(
                &array_specs,
                &json!({"ids": {"type": "array", "value": "[1,"}})
            )
            .is_err()
        );

        let num_specs = vec![SqlParamSpec {
            name: "age".into(),
            default_type: SqlParamType::String,
        }];
        assert!(
            form_parameters(
                &num_specs,
                &json!({"age": {"type": "number", "value": "\"not-a-number\""}})
            )
            .is_err()
        );
    }

    #[test]
    fn recognizes_empty_sources_table_error() {
        let error = Error::Invalid("plugin sources require [[data-source]] tables".into());
        assert!(is_empty_sources_table_error(&error));
        assert!(!is_empty_sources_table_error(&Error::Invalid(
            "other error".into()
        )));
    }

    #[test]
    fn accepts_empty_parameter_list_without_fields() {
        assert_eq!(form_parameters(&[], &Value::Null).unwrap(), json!({}));
        assert_eq!(form_parameters(&[], &json!({})).unwrap(), json!({}));
    }

    #[test]
    fn extracts_dedented_sql_preview_from_statement() {
        let xml = "<mapper namespace=\"demo.M\">\n    <select id=\"tree\">\n        select id\n        from demo\n    </select>\n</mapper>";
        let mapper = parse_mapper(xml).unwrap();
        let statement = mapper.statement("tree").unwrap();
        assert_eq!(
            statement_sql_preview(xml, statement),
            "select id\nfrom demo"
        );
    }

    #[test]
    fn extracts_config_file_name_from_unix_and_windows_paths() {
        assert_eq!(
            config_file_name("/Users/dev/project/src/main/resources/application-dev.yml"),
            "application-dev.yml"
        );
        assert_eq!(
            config_file_name(r"C:\repo\resources\application-local.properties"),
            "application-local.properties"
        );
    }

    #[test]
    fn keeps_dotted_test_parameter_as_one_path() {
        let mut params = BTreeMap::new();
        collect_test_names_with_locals("user.name != null", &BTreeSet::new(), &mut params);
        assert_eq!(
            params.keys().cloned().collect::<Vec<_>>(),
            vec!["user.name"]
        );
    }

    #[test]
    fn disambiguates_duplicate_config_names_across_modules() {
        let mut configs = vec![
            parse_config(
                "module-a/src/main/resources/application-dev.yml",
                "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_a\n",
            )
            .unwrap(),
            parse_config(
                "module-b/src/main/resources/application-dev.yml",
                "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_b\n",
            )
            .unwrap(),
            parse_config(
                "src/main/resources/application-local.yml",
                "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_local\n",
            )
            .unwrap(),
        ];
        disambiguate_source_names(&mut configs);
        assert_eq!(
            configs[0].source.name,
            "MyBatisX / module-a/application-dev.yml"
        );
        assert_eq!(
            configs[1].source.name,
            "MyBatisX / module-b/application-dev.yml"
        );
        assert_eq!(configs[2].source.name, "MyBatisX / application-local.yml");
    }

    #[test]
    fn filters_production_profiles_without_false_positives() {
        let base = "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n";
        for path in [
            "src/main/resources/application-prod.yml",
            "src/main/resources/application-prd.yml",
            "src/main/resources/application-release.yml",
            "src/main/resources/application-uat.yml",
            "prod/application.yml",
        ] {
            assert!(parse_config(path, base).is_none(), "should exclude {path}");
        }
        assert!(
            parse_config(
                "src/main/resources/application.yml",
                "spring:\n  profiles:\n    active: prod\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
            )
            .is_none()
        );
        assert!(
            parse_config(
                "src/main/resources/application.yml",
                "spring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
            )
            .is_none()
        );
        assert!(
            parse_config(
                "product-service/src/main/resources/application-dev.yml",
                base,
            )
            .is_some()
        );
        assert!(
            parse_config("src/main/resources/application-product-service.yml", base,).is_some()
        );
        assert!(
            parse_config(
                "src/main/resources/application.yml",
                "spring:\n  config:\n    activate:\n      on-profile: '!prod'\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
            )
            .is_some()
        );
        assert!(profile_expression_contains_production("prod"));
        assert!(profile_expression_contains_production("pre-prod,dev"));
        assert!(profile_expression_contains_production("release"));
        assert!(profile_expression_contains_production("uat"));
        assert!(!profile_expression_contains_production("product-service"));
        assert!(!profile_expression_contains_production("!prod"));
    }

    #[test]
    fn handles_yaml_quoted_values_and_comments() {
        let config = parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app?useSSL=false # comment\n    username: 'dev#user'\n    password: \"p#ss\\\"word\"\n",
        )
        .unwrap();
        assert_eq!(config.source.database.as_deref(), Some("app"));
        assert_eq!(config.source.user.as_deref(), Some("dev#user"));
        assert_eq!(config.password.as_deref(), Some("p#ss\"word"));
        assert!(config.source.options.is_empty());
    }

    #[test]
    fn expands_placeholders_and_rejects_unresolved_values() {
        let none = BTreeMap::new();
        assert_eq!(
            expand_placeholders(
                "jdbc:mysql://${DB_HOST:127.0.0.1}:${DB_PORT:3306}/${DB_NAME:app}",
                &none
            )
            .unwrap(),
            "jdbc:mysql://127.0.0.1:3306/app"
        );
        assert_eq!(
            expand_placeholders("${A:${B:fallback}}", &none).unwrap(),
            "fallback"
        );
        assert_eq!(
            expand_placeholders("${DB_HOST}", &none).unwrap_err(),
            "DB_HOST"
        );
        assert!(
            parse_config(
                "src/main/resources/application-dev.yml",
                "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST}/app\n",
            )
            .is_none()
        );
        let config = parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:${DB_PORT:3306}/${DB_NAME:app}\n    username: ${DB_USER:dev}\n    password: ${DB_PASSWORD:secret}\n",
        )
        .unwrap();
        assert_eq!(config.source.host.as_deref(), Some("127.0.0.1"));
        assert_eq!(config.source.user.as_deref(), Some("dev"));
        assert_eq!(config.password.as_deref(), Some("secret"));
    }

    #[test]
    fn parses_multi_document_yaml_profiles() {
        let prod_document = "spring:\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n---\nspring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://prod:3306/prod\n";
        assert!(parse_config("src/main/resources/application.yml", prod_document).is_none());

        let active_dev = "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://base:3306/base\n---\nspring:\n  config:\n    activate:\n      on-profile: dev\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n";
        let config = parse_config("src/main/resources/application.yml", active_dev).unwrap();
        assert_eq!(config.source.host.as_deref(), Some("dev"));
        assert_eq!(config.source.database.as_deref(), Some("dev"));

        let profile_file = "spring:\n  datasource:\n    url: jdbc:mysql://base:3306/base\n---\nspring:\n  config:\n    activate:\n      on-profile: dev\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n";
        let config = parse_config("src/main/resources/application-dev.yml", profile_file).unwrap();
        assert_eq!(config.source.host.as_deref(), Some("dev"));
    }

    #[test]
    fn preserves_non_secret_jdbc_options() {
        let mysql = parse_jdbc_url(
            "jdbc:mysql://user:secret@localhost:3306/app?useSSL=false&serverTimezone=Asia%2FShanghai&user=leak&password=secret",
        )
        .unwrap();
        assert!(mysql.options.contains(&("useSSL".into(), "false".into())));
        assert!(
            mysql
                .options
                .contains(&("serverTimezone".into(), "Asia/Shanghai".into()))
        );
        assert!(!mysql.options.iter().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "user" | "password" | "username"
            )
        }));

        let sqlserver = parse_jdbc_url(
            "jdbc:sqlserver://localhost:1433;databaseName=app;encrypt=true;trustServerCertificate=true;password=secret",
        )
        .unwrap();
        assert_eq!(sqlserver.database.as_deref(), Some("app"));
        assert!(
            sqlserver
                .options
                .contains(&("encrypt".into(), "true".into()))
        );
        assert!(
            sqlserver
                .options
                .contains(&("trustServerCertificate".into(), "true".into()))
        );
        assert!(!sqlserver.options.iter().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "password" | "databasename"
            )
        }));

        let sqlite = parse_jdbc_url("jdbc:sqlite:file:/tmp/app.db?mode=ro&cache=shared").unwrap();
        assert_eq!(sqlite.database.as_deref(), Some("/tmp/app.db"));
        assert!(sqlite.options.contains(&("mode".into(), "ro".into())));
        assert!(sqlite.options.contains(&("cache".into(), "shared".into())));
    }

    #[test]
    fn parses_toml_comments_and_profile_arrays() {
        let values = parse_toml(
            "[spring.datasource]\nurl = \"jdbc:mysql://localhost:3306/app\" # comment\nusername = \"dev\"\n[spring.profiles]\nactive = [\"dev\", \"local\"]\n",
        );
        assert_eq!(
            values["spring.datasource.url"],
            "jdbc:mysql://localhost:3306/app"
        );
        assert_eq!(values["spring.profiles.active"], "dev,local");
    }

    #[test]
    fn discovers_and_merges_base_and_profile_configs() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        mock.add_file(
            "src/main/resources/application.yml",
            "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:3306/base\n    username: dev\n    password: \"p#ss\"\n",
        );
        mock.add_file(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:3306/dev\n    password: devpass\n",
        );
        mock.add_file(
            "src/main/resources/application-prod.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://prod:3306/prod\n",
        );
        mock.add_file(
            "target/classes/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://target:3306/target\n",
        );
        mock.add_file(
            "product-service/src/main/resources/application-local.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://product:3306/product\n",
        );

        let configs = discover_configs(&project).unwrap();
        assert!(
            configs
                .iter()
                .all(|config| !config.path.contains("prod.yml")
                    && !config.path.contains("target/"))
        );
        let dev = configs
            .iter()
            .find(|config| {
                config
                    .path
                    .ends_with("src/main/resources/application-dev.yml")
            })
            .unwrap();
        assert_eq!(dev.source.database.as_deref(), Some("dev"));
        assert_eq!(dev.source.user.as_deref(), Some("dev"));
        assert_eq!(dev.password.as_deref(), Some("devpass"));
        assert!(dev.source.name.starts_with("MyBatisX / "));
        assert!(
            configs
                .iter()
                .all(|config| !config.path.ends_with("src/main/resources/application.yml"))
        );

        let local = configs
            .iter()
            .find(|config| config.path.ends_with("application-local.yml"))
            .unwrap();
        assert_eq!(local.source.database.as_deref(), Some("product"));
        assert_eq!(
            local.source.name,
            "MyBatisX / product-service/application-local.yml"
        );
    }

    #[test]
    fn does_not_fallback_to_unrelated_user_data_source() {
        let config = parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
        )
        .unwrap();
        let unrelated_prod = ConnectedDataSource {
            source_id: "user-prod".into(),
            name: "prod-readonly".into(),
            driver: "mysql".into(),
            database: Some("app".into()),
        };
        assert_eq!(
            match_connected_source(&[], &[unrelated_prod], &config),
            None
        );

        let same_name_without_prefix = ConnectedDataSource {
            source_id: "user-same-name".into(),
            name: "application-dev.yml".into(),
            driver: "mysql".into(),
            database: Some("app".into()),
        };
        assert_eq!(
            match_connected_source(&[], &[same_name_without_prefix], &config),
            None
        );

        let already_connected = ConnectedDataSource {
            source_id: "plugin-existing".into(),
            name: config.source.name.clone(),
            driver: "mysql".into(),
            database: Some("app".into()),
        };
        assert_eq!(
            match_connected_source(
                std::slice::from_ref(&already_connected),
                std::slice::from_ref(&already_connected),
                &config,
            ),
            None
        );
    }

    #[test]
    fn matches_connected_source_by_name_and_driver_case_insensitively() {
        let config = parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:sqlserver://127.0.0.1:1433;databaseName=app\n",
        )
        .unwrap();
        let connected = ConnectedDataSource {
            source_id: "host-id-1".into(),
            name: config.source.name.clone(),
            driver: "sqlserver".into(),
            database: Some("app".into()),
        };
        assert_eq!(
            match_connected_source(&[], std::slice::from_ref(&connected), &config).as_deref(),
            Some("host-id-1")
        );
        let duplicate = ConnectedDataSource {
            source_id: "host-id-2".into(),
            ..connected.clone()
        };
        assert_eq!(
            match_connected_source(&[], &[connected, duplicate], &config),
            None
        );
    }

    /// 和 OpenIDEA 一样按数据源 id 保存密码：更新数据源会断开连接，但保留密码；删除时一起清掉。
    #[derive(Default)]
    struct FakeHost {
        sources: RefCell<BTreeMap<String, PluginDataSource>>,
        passwords: RefCell<BTreeMap<String, String>>,
        /// 插件存过的密码；`passwords` 里的可能已经被用户改掉。
        given: RefCell<BTreeMap<String, String>>,
        connected: RefCell<BTreeSet<String>>,
        /// 每次连接时发给数据库的：主机和密码。
        logins: RefCell<Vec<(String, Option<String>)>>,
    }

    impl SourceHost for FakeHost {
        fn owned_sources(&self) -> Result<Vec<String>, Error> {
            Ok(self.sources.borrow().keys().cloned().collect())
        }
        fn upsert(&self, config: &SqlConfig) -> Result<(), Error> {
            let source = config.source.clone();
            self.connected.borrow_mut().remove(&source.id);
            self.sources.borrow_mut().insert(source.id.clone(), source);
            Ok(())
        }
        fn remove(&self, id: &str) -> Result<(), Error> {
            self.connected.borrow_mut().remove(id);
            self.passwords.borrow_mut().remove(id);
            self.sources
                .borrow_mut()
                .remove(id)
                .map(|_| ())
                .ok_or_else(|| Error::NotFound(id.to_owned()))
        }
        fn set_credential(&self, id: &str, password: &str) -> Result<(), Error> {
            for saved in [&self.passwords, &self.given] {
                saved
                    .borrow_mut()
                    .insert(id.to_owned(), password.to_owned());
            }
            Ok(())
        }
        fn gave_credential(&self, id: &str, password: &str) -> bool {
            self.given
                .borrow()
                .get(id)
                .is_some_and(|given| given == password)
        }
        fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error> {
            let live = self.connected.borrow().contains(&source.id);
            Ok(live.then(|| format!("plugin-{}", source.id)))
        }
        fn connect(&self, id: &str) -> Result<(), Error> {
            let host = self.sources.borrow()[id].host.clone().unwrap_or_default();
            let password = self.passwords.borrow().get(id).cloned();
            self.logins.borrow_mut().push((host, password));
            self.connected.borrow_mut().insert(id.to_owned());
            Ok(())
        }
        fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
            let sources = self.sources.borrow();
            Ok(self
                .connected
                .borrow()
                .iter()
                .map(|id| ConnectedDataSource {
                    source_id: format!("plugin-{id}"),
                    name: sources[id].name.clone(),
                    driver: sources[id].driver.clone(),
                    database: sources[id].database.clone(),
                })
                .collect())
        }
    }

    const DEV_YML: &str = "src/main/resources/application-dev.yml";

    fn postgres(host: &str, extra: &str) -> SqlConfig {
        let text = format!(
            "spring:\n  datasource:\n    url: jdbc:postgresql://{host}:5432/app\n    username: dev\n{extra}"
        );
        parse_config(DEV_YML, &text).unwrap()
    }

    #[test]
    fn a_changed_endpoint_never_receives_the_saved_password() {
        for password_line in [
            "",
            "    password: ''\n",
            "    password: ${MYBATISX_TEST_UNSET_PASSWORD}\n",
        ] {
            let host = FakeHost::default();
            connect_config(&host, &postgres("a.test", "    password: secret-a\n")).unwrap();
            connect_config(&host, &postgres("b.test", password_line)).unwrap();
            assert_eq!(
                *host.logins.borrow(),
                [
                    ("a.test".to_owned(), Some("secret-a".to_owned())),
                    ("b.test".to_owned(), None),
                ],
                "{password_line:?}"
            );
            // A 的数据源和密码也不留着。
            assert_eq!(host.sources.borrow().len(), 1);
            assert!(host.passwords.borrow().is_empty());
        }
    }

    #[test]
    fn every_part_of_the_connection_target_gets_its_own_source_id() {
        let id = |url: &str, user: &str| {
            let text = format!("spring:\n  datasource:\n    url: {url}\n    username: {user}\n");
            parse_config(DEV_YML, &text).unwrap().source.id
        };
        let targets = [
            ("jdbc:postgresql://a.test:5432/app", "dev"),
            ("jdbc:mysql://a.test:5432/app", "dev"),
            ("jdbc:postgresql://b.test:5432/app", "dev"),
            ("jdbc:postgresql://a.test:5433/app", "dev"),
            ("jdbc:postgresql://a.test:5432/other", "dev"),
            ("jdbc:postgresql://a.test:5432/app", "admin"),
            ("jdbc:postgresql://a.test:5432/app?sslmode=require", "dev"),
            ("jdbc:postgresql://a.test:5432/app?sslmode=disable", "dev"),
        ];
        let ids: BTreeSet<_> = targets.iter().map(|(url, user)| id(url, user)).collect();
        assert_eq!(ids.len(), targets.len());
        assert!(ids.iter().all(|id| id.len() <= 128));
    }

    #[test]
    fn the_same_target_keeps_a_password_typed_in_the_ide() {
        let host = FakeHost::default();
        let config = postgres("a.test", "");
        connect_config(&host, &config).unwrap();
        host.set_credential(&config.source.id, "typed").unwrap();
        connect_config(&host, &postgres("a.test", "")).unwrap();
        assert_eq!(
            host.logins.borrow().last(),
            Some(&("a.test".to_owned(), Some("typed".to_owned())))
        );
    }

    #[test]
    fn a_password_typed_in_the_ide_survives_until_the_one_in_the_file_changes() {
        let host = FakeHost::default();
        let login = |password: &str| {
            let config = postgres("a.test", &format!("    password: {password}\n"));
            connect_config(&host, &config).unwrap();
            host.logins.borrow().last().unwrap().1.clone().unwrap()
        };
        assert_eq!(login("old"), "old");
        // 登录被拒绝时 IDE 会问，用户填的存在宿主里。
        for password in host.passwords.borrow_mut().values_mut() {
            *password = "typed".to_owned();
        }
        assert_eq!(login("old"), "typed");
        assert_eq!(login("new"), "new");
        // 用户在 Database 窗口删掉了数据源：密码跟着没了，要重新存。
        host.sources.borrow_mut().clear();
        host.passwords.borrow_mut().clear();
        assert_eq!(login("new"), "new");
    }

    /// 运行一次，查询依次报 `errors` 里的错，报完就成功；返回登录次数、查询次数、有没有结果。
    fn runs(host: &FakeHost, config: &SqlConfig, errors: Vec<Error>) -> (usize, usize, bool) {
        let errors = RefCell::new(errors);
        let queries = RefCell::new(0);
        let logins = host.logins.borrow().len();
        let result = query_config(host, config, |_| {
            *queries.borrow_mut() += 1;
            let mut errors = errors.borrow_mut();
            if errors.is_empty() {
                return Ok(Default::default());
            }
            Err(errors.remove(0))
        });
        let logins = host.logins.borrow().len() - logins;
        (logins, queries.into_inner(), result.is_ok())
    }

    #[test]
    fn a_live_connection_is_used_again() {
        let host = FakeHost::default();
        let config = postgres("a.test", "    password: old\n");
        assert_eq!(runs(&host, &config, vec![]), (1, 1, true));
        assert_eq!(runs(&host, &config, vec![]), (0, 1, true));
        // 地址或密码变了就要重新连接。
        assert_eq!(runs(&host, &postgres("b.test", ""), vec![]), (1, 1, true));
        let changed = postgres("b.test", "    password: new\n");
        assert_eq!(runs(&host, &changed, vec![]), (1, 1, true));
        assert_eq!(runs(&host, &changed, vec![]), (0, 1, true));
    }

    #[test]
    fn a_connection_that_is_gone_is_opened_again_once() {
        let failed = |message: &str| Error::Failed(message.into());
        let invalid = |message: &str| Error::Invalid(message.into());
        let denied = |message: &str| Error::Denied(message.into());
        let host = FakeHost::default();
        let config = postgres("a.test", "");
        assert_eq!(runs(&host, &config, vec![]), (1, 1, true));
        for gone in [
            failed("connection reset by peer"),
            invalid("Connect the data source in the Database tool window first"),
            denied("[28P01] password authentication failed"),
        ] {
            let message = gone.to_string();
            assert_eq!(runs(&host, &config, vec![gone]), (1, 2, true), "{message}");
        }
        // 重新连上还是不行，就到此为止。
        let twice = vec![failed("reset"), failed("reset")];
        assert_eq!(runs(&host, &config, twice), (1, 2, false));
        // SQL 写错了、等到超时、没有权限，都不是连接的问题。
        for other in [
            invalid("[42P01] relation \"t\" does not exist"),
            failed("Database query execution timed out"),
            denied("database.query"),
        ] {
            let message = other.to_string();
            let once = runs(&host, &config, vec![other]);
            assert_eq!(once, (0, 1, false), "{message}");
        }
    }

    #[test]
    fn the_preview_shows_the_sql_that_will_run() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/M.xml",
            r#"<mapper namespace="a.M">
    <sql id="Columns">
        id, order_no, customer_id
    </sql>
    <select id="search">
        select <include refid="Columns"/>
        from orders
        <where>
            <if test="query.status != null">
                and status = #{query.status}
            </if>
            <if test="query.customerIds != null and query.customerIds.size() > 0">
                and customer_id in
                <foreach collection="query.customerIds" item="id" open="(" separator="," close=")">#{id}</foreach>
            </if>
        </where>
        order by created_at desc
    </select>
    <select id="byIds">
        select id from orders where id in
        <foreach collection="ids" item="id" open="(" separator="," close=")">#{id}</foreach>
    </select>
</mapper>"#,
        );
        mock.add_file(
            &format!("/project/{DEV_YML}"),
            "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n",
        );
        let ctx = mock.invocation();
        let pending = super::prepare(&ctx, "/project/M.xml", "search").unwrap();
        let preview = |status: &str, ids: &str| {
            let fields = json!({"query.status": {"type": "string", "value": status}, "query.customerIds": {"type": "array", "value": ids}});
            super::preview_form(&pending, "", &fields)
        };
        let words = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
        let bare = "select id, order_no, customer_id from orders order by created_at desc";
        assert_eq!(words(&preview("", "").unwrap()), bare);
        assert_eq!(
            words(&preview("PAID", "[1, 2, 3]").unwrap()),
            "select id, order_no, customer_id from orders WHERE status = 'PAID' and customer_id in (1,2,3) order by created_at desc"
        );
        // 填到一半不合法时说明原因。
        let half = preview("PAID", "[1, 2").unwrap_err().to_string();
        assert!(half.contains("query.customerIds"), "{half}");

        let payload = super::dialog_payload(&pending);
        assert_eq!(words(payload["sqlPreview"].as_str().unwrap()), bare);
        assert_eq!(payload["sqlRendered"], json!(true));
        // 集合没填时 MyBatis 会报错，先显示原文。
        let pending = super::prepare(&ctx, "/project/M.xml", "byIds").unwrap();
        let payload = super::dialog_payload(&pending);
        assert_eq!(payload["sqlRendered"], json!(false));
        assert!(payload["sqlPreview"].as_str().unwrap().contains("<foreach"));
    }

    #[test]
    fn a_statement_runs_on_the_connection_that_is_already_open() {
        let mock = MockHost::install();
        mock.add_file(
            "/project/M.xml",
            "<mapper namespace=\"a.M\"><select id=\"q\">select 1</select></mapper>",
        );
        mock.add_file(
            &format!("/project/{DEV_YML}"),
            "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n    password: S3cret\n",
        );
        let ctx = mock.invocation();
        let project = ctx.project().unwrap();
        let pending = super::prepare(&ctx, "/project/M.xml", "q").unwrap();
        let config = &pending.configs[0];
        let id = &config.source.id;
        project.upsert_data_source(&config.source).unwrap();
        SourceHost::set_credential(&project, id, "S3cret").unwrap();
        let storage = format!("{:?}", mock.storage());
        assert!(!storage.contains("S3cret"), "{storage}");

        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "host-id".into(),
                name: config.source.name.clone(),
                driver: "mysql".into(),
                database: Some("app".into()),
            }],
        );
        mock.set_database_query_result("/project", "host-id", "select 1", Default::default());
        let run = |host: &str| {
            let table = format!(
                "[[data-source]]\nid = \"host-id\"\nhost = \"{host}\"\nport = 3306\ndatabase = \"app\"\nurl = \"\"\npluginSourceId = \"{id}\"\n\n[data-source.options]\nhost = \"no\"\n"
            );
            mock.add_file(".openidea/data-sources.toml", &table);
            super::execute_pending(&ctx, &pending, &config.key(), &json!({})).is_ok()
        };
        assert!(run("db"));
        // 用户在 IDE 里把它改到了别的服务器，和弹窗里显示的不是一个库。
        assert!(!run("other"));
        // 别的项目里同一个 id 不能当成已经存过密码。
        assert!(SourceHost::gave_credential(&project, id, "S3cret"));
        assert!(!SourceHost::gave_credential(&project, id, "changed"));
        mock.set_project_root(Some("/another"));
        let another = mock.invocation().project().unwrap();
        assert!(!SourceHost::gave_credential(&another, id, "S3cret"));
    }

    /// `popup = true` 的窗口在 IDE 失去焦点时会关掉：去别处复制一个 id 回来，填好的参数就没了。
    #[test]
    fn the_dialogs_stay_open_while_another_program_is_used() {
        assert!(!include_str!("../plugin.toml").contains("popup"));
    }

    #[test]
    fn connecting_removes_the_source_of_an_earlier_version_and_no_other() {
        let host = FakeHost::default();
        let config = postgres("b.test", "");
        let other = parse_config(
            "other/src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:postgresql://c.test:5432/app\n    password: secret-c\n",
        )
        .unwrap();
        connect_config(&host, &other).unwrap();
        // 0.3.9 及以前的 id 只由路径决定。
        let mut old = postgres("a.test", "");
        old.source.id = source_id_prefix(DEV_YML);
        host.upsert(&old).unwrap();
        host.set_credential(&old.source.id, "secret-a").unwrap();

        connect_config(&host, &config).unwrap();
        assert_eq!(
            host.logins.borrow().last(),
            Some(&("b.test".to_owned(), None))
        );
        assert!(!host.sources.borrow().contains_key(&old.source.id));
        assert_eq!(
            host.passwords.borrow().keys().collect::<Vec<_>>(),
            [&other.source.id]
        );
    }

    fn accepted(dialect: SqlDialect, sql: &str) -> bool {
        ensure_readonly_query(sql, dialect).is_ok()
    }

    #[test]
    fn the_guard_refuses_statements_hidden_by_lexing_differences() {
        use SqlDialect::{MySql, Postgres, SqlServer, Sqlite, Standard};
        let hidden = [
            // MySQL 的双引号字符串里，反斜杠也是转义。
            (MySql, r#"SELECT "\"" ; DELETE FROM users -- ""#),
            (MySql, "SELECT $$ ' $$ ; DELETE FROM users -- '"),
            (Postgres, "SELECT 1 -- x\r; DELETE FROM users"),
            (Postgres, "SELECT 1 AS 中$$; DELETE FROM users --$$"),
            (Postgres, "SELECT $中$ ' $中$ ; DELETE FROM users -- '"),
            (Postgres, "SELECT 1 AS \u{3000}$$; DELETE FROM users --$$"),
            // SQL Server 的语句之间可以没有分号。
            (SqlServer, "SELECT 1 SHUTDOWN"),
            (SqlServer, "SELECT 1 KILL 53"),
            (SqlServer, "SELECT 1 BACKUP DATABASE app TO DISK = 'x'"),
            (SqlServer, "SELECT 1 DENY SELECT ON users TO app"),
            (SqlServer, "SELECT 1 DUMP DATABASE app TO DISK = 'x'"),
            (SqlServer, "SELECT 1. DELETE FROM users"),
            (SqlServer, "SELECT 1\u{a0}DELETE FROM users"),
            (
                SqlServer,
                "SELECT * FROM OPENQUERY(other, 'DELETE FROM users')",
            ),
            (SqlServer, "SELECT * FROM users WITH (UPDLOCK) WHERE id = 1"),
            (SqlServer, "SELECT 1e5.DELETE FROM users"),
            (SqlServer, "SELECT 1\u{200b}DELETE\u{200b}FROM users"),
            // 换行隔开的第二段沿用 `E'…'` 的反斜杠规则。
            (
                Postgres,
                "SELECT E'a'\n'b\\'' , 'c\\' ; DELETE FROM users -- '",
            ),
            (
                Postgres,
                "SELECT U&\"set!0076al\" UESCAPE '!' ('users_id_seq', 1)",
            ),
            // SQLite 的参数名后面可以带括号，里面的引号不算引号。
            (Sqlite, "SELECT $a(') ; DELETE FROM users -- '"),
            // 引号没闭合时，前面的部分照样要查。
            (Postgres, "SELECT 1; DELETE FROM users WHERE a = 'x\\'"),
            (Postgres, "DELETE FROM users WHERE a = 'x\\'"),
            (MySql, "SELECT 'unterminated"),
            (MySql, "SELECT \"unterminated"),
            // 不知道是哪种库时，按每一种检查。
            (Standard, "SELECT q'[']' FROM dual FOR UPDATE -- '"),
            (Standard, "SELECT 1 // '\n INTO x -- '"),
            (Standard, r#"SELECT "\"" ; DELETE FROM users -- ""#),
            (Standard, "SELECT 1 AS 中$$; DELETE FROM users --$$"),
            (Standard, "SELECT 1 KILL 53"),
        ];
        let missed: Vec<_> = hidden
            .iter()
            .filter(|(dialect, sql)| accepted(*dialect, sql))
            .collect();
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[test]
    fn the_guard_refuses_functions_that_write() {
        for sql in [
            "SELECT setval('users_id_seq', 1)",
            "SELECT pg_catalog.setval('users_id_seq', 1)",
            "SELECT \"setval\"('users_id_seq', 1)",
            "SELECT nextval('users_id_seq')",
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity",
            "SELECT dblink_exec('dbname=x', 'DROP TABLE users')",
            "SELECT query_to_xml('select setval(''s'', 1)', true, true, '')",
        ] {
            assert!(!accepted(SqlDialect::Postgres, sql), "{sql}");
        }
        for (dialect, sql) in [
            (SqlDialect::Oracle, "SELECT users_seq.NEXTVAL FROM dual"),
            (SqlDialect::SqlServer, "SELECT NEXT VALUE FOR users_seq"),
            (SqlDialect::MySql, "SELECT NEXT VALUE FOR users_seq"),
        ] {
            assert!(!accepted(dialect, sql), "{sql}");
        }
    }

    #[test]
    fn the_guard_accepts_ordinary_queries() {
        use SqlDialect::{MySql, Oracle, Postgres, SqlServer, Sqlite, Standard};
        for (dialect, sql) in [
            (
                MySql,
                "SELECT `delete`, t.update FROM t WHERE a = 'it''s' -- 说明\r\n AND b = 1.5",
            ),
            (
                MySql,
                "SELECT \"中文\" AS 名称, COUNT(*) FROM 用户表 WHERE 姓名 LIKE '%张%'",
            ),
            (MySql, "SELECT CONCAT(\"a\", 'b') FROM t LIMIT 10"),
            (
                Postgres,
                "SELECT 名称, $$it's$$ FROM 用户 WHERE id = 1e5 AND x > .5",
            ),
            (Postgres, "SELECT nextval, setval FROM t"),
            (
                Postgres,
                r"SELECT * FROM t WHERE a LIKE '%x\_%' ESCAPE '\' AND b = 1",
            ),
            (Postgres, r"SELECT * FROM t WHERE dir = 'C:\'"),
            (
                Postgres,
                r"SELECT E'a\'b', 'c' FROM t WHERE x = E'\\' AND y = 'z'",
            ),
            (
                Postgres,
                "SELECT copy, load, call, max(a) import FROM t WHERE price::numeric(10,2) > 1",
            ),
            (
                MySql,
                "SELECT INSERT(phone, 4, 4, '****'), import, commit FROM t USE INDEX (idx_a)",
            ),
            (
                Sqlite,
                "SELECT json_extract(a, '$.b') FROM t WHERE c = 'x@y'",
            ),
            (Standard, "SELECT * FROM t USE INDEX (idx_a) WHERE a = 1"),
            (Standard, r"SELECT * FROM t WHERE a LIKE '%x\_%' ESCAPE '\'"),
            (
                SqlServer,
                "SELECT TOP 10 [use], t.[kill] FROM t ORDER BY 1 OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY",
            ),
            (Oracle, "SELECT q'[it's]' FROM dual WHERE ROWNUM <= 10"),
            (Sqlite, "WITH a AS (SELECT 1 AS n) SELECT n FROM a"),
            (
                Standard,
                "SELECT a.id, b.name FROM a LEFT JOIN b ON a.id = b.id WHERE a.note = '你好'",
            ),
        ] {
            let checked = ensure_readonly_query(sql, dialect).map_err(|e| e.to_string());
            assert_eq!(checked, Ok(()), "{sql}");
        }
    }

    const RESOURCES: &str = "src/main/resources";
    const SOME_SOURCE: &str = "spring:\n  datasource:\n    url: jdbc:mysql://some-db:3306/app\n";

    fn found(root: &str, files: &[(&str, &str)]) -> Vec<SqlConfig> {
        let mock = MockHost::install();
        mock.set_project_root(Some(root));
        for (path, text) in files {
            mock.add_file(&format!("{root}/{path}"), text);
        }
        discover_configs(&mock.invocation().project().unwrap()).unwrap_or_default()
    }

    /// 从这个文件里能连到哪些主机。
    fn hosts(file: &str, text: &str) -> Vec<String> {
        found("/project", &[(&format!("{RESOURCES}/{file}"), text)])
            .into_iter()
            .filter_map(|config| config.source.host)
            .collect()
    }

    #[test]
    fn production_environments_are_not_offered() {
        for name in [
            "prod",
            "prod1",
            "prod01",
            "prodcn",
            "hcprod",
            "hc-prod",
            "prod-cn",
            "prd2",
            "uat",
            "online",
            "live",
            "pre",
            "pro",
            "stg",
            "staging",
            "release",
            "gray",
            "hcuat",
            "product",
            "生产",
            "线上环境",
        ] {
            let file = format!("application-{name}.yml");
            assert!(hosts(&file, SOME_SOURCE).is_empty(), "{name}");
            let document = format!("spring:\n  profiles: {name}\n---\n{SOME_SOURCE}");
            assert!(hosts("application.yml", &document).is_empty(), "{name}");
        }
        for name in [
            "dev",
            "hc-dev",
            "test",
            "local",
            "sit",
            "product-service",
            "producer",
            "preview",
            "project",
            "nonprod",
            "non-prod",
        ] {
            let file = format!("application-{name}.yml");
            assert_eq!(hosts(&file, SOME_SOURCE), ["some-db"], "{name}");
        }
    }

    #[test]
    fn production_directories_are_judged_inside_the_project() {
        let dev = |dir: &str| format!("{dir}/application-dev.yml");
        for root in [
            "/work/release/app",
            "/work/uat/app",
            "/build/app",
            "/out/app-prod",
        ] {
            let configs = found(root, &[(&dev(RESOURCES), SOME_SOURCE)]);
            assert_eq!(configs.len(), 1, "{root}");
        }
        // `online` 是模块名时可以用，是配置目录名时不行。
        let offered = |dir: &str| !found("/project", &[(&dev(dir), SOME_SOURCE)]).is_empty();
        assert!(offered("online/src/main/resources"));
        assert!(!offered("app/src/main/resources/online"));
        assert!(!offered("app/config/prod1"));
        assert!(!offered("deploy-prod/src/main/resources"));
        // 模块在 `src` 前面，后面的都是环境；没有 `src` 的是部署用的目录。
        for dir in [
            "app/src/main/resources-online",
            "app/src/main/resources_live",
            "src/main/resources-pre",
            "src/main/online",
            // 每个环境一个工程：放配置的目录里，`src` 前面的也是环境。
            "envs/online/src/main/resources",
            "config/pre/app/src/main/resources",
            "deploy/online",
            "deploy/online-hz",
            "docker/live",
            "k8s/pro",
            "online-config",
        ] {
            assert!(!offered(dir), "{dir}");
        }
        for dir in [
            "pre-sale/src/main/resources",
            "backend/src/live/src/main/resources",
            "online-edu/config",
            "pre-sale",
            "src/main/resources-dev",
            "deploy/dev",
        ] {
            assert!(offered(dir), "{dir}");
        }
    }

    #[test]
    fn a_base_file_that_activates_production_rules_out_the_other_base_files() {
        let active = "spring:\n  profiles:\n    active: prod\n";
        let source = "spring.datasource.url=jdbc:mysql://some-db:3306/app\n";
        for (activating, text, holding, source) in [
            (
                "application.properties",
                "spring.profiles.active=prod\n",
                "application.yml",
                SOME_SOURCE,
            ),
            ("application.yml", active, "application.properties", source),
            ("application.yaml", active, "application.yml", SOME_SOURCE),
            // Spring 把 `config/` 和它的上级目录一起读。
            (
                "application.yml",
                active,
                "config/application.yml",
                SOME_SOURCE,
            ),
            (
                "config/application.yml",
                active,
                "application.yml",
                SOME_SOURCE,
            ),
        ] {
            let path = |file: &str| format!("{RESOURCES}/{file}");
            let configs = found(
                "/project",
                &[
                    (&path(activating), text),
                    (&path(holding), source),
                    (&path("application-dev.yml"), SOME_SOURCE),
                    ("other/src/main/resources/application.yml", SOME_SOURCE),
                ],
            );
            let offered: Vec<_> = configs.iter().map(|config| config.path.as_str()).collect();
            assert_eq!(
                offered,
                [
                    "/project/src/main/resources/application-dev.yml",
                    "/project/other/src/main/resources/application.yml",
                ],
                "{activating} + {holding}"
            );
        }
    }

    #[test]
    fn production_is_also_known_by_other_names() {
        for name in [
            "formal",
            "official",
            "shengchan",
            "zhengshi",
            "yufa",
            "formal2",
        ] {
            assert!(
                hosts(&format!("application-{name}.yml"), SOME_SOURCE).is_empty(),
                "{name}"
            );
        }
        // 模块名里有这些词不算。
        let module = "official-account/src/main/resources/application-dev.yml";
        assert_eq!(found("/project", &[(module, SOME_SOURCE)]).len(), 1);
    }

    #[test]
    fn a_production_profile_is_seen_behind_a_byte_order_mark() {
        let yml = format!("\u{feff}{SOME_SOURCE}  profiles:\n    active: prod\n");
        assert!(hosts("application.yml", &yml).is_empty());
        let properties = "\u{feff}spring.profiles.active=prod\nspring.datasource.url=jdbc:mysql://some-db:3306/app\n";
        assert!(hosts("application.properties", properties).is_empty());
        assert_eq!(
            hosts("application-dev.yml", &format!("\u{feff}{SOME_SOURCE}")),
            ["some-db"]
        );
    }

    #[test]
    fn a_document_for_a_cloud_platform_is_not_development() {
        for key in ["on-cloud-platform", "onCloudPlatform"] {
            let text = format!(
                "{SOME_SOURCE}---\nspring:\n  config:\n    activate:\n      {key}: kubernetes\n  datasource:\n    url: jdbc:mysql://cluster-db:3306/app\n"
            );
            assert_eq!(hosts("application.yml", &text), ["some-db"]);
        }
    }

    #[test]
    fn a_source_that_only_production_uses_gives_way_to_the_one_of_the_others() {
        let with = |condition: &str, rest: &str| {
            let text = format!(
                "{SOME_SOURCE}---\nspring:\n  config:\n    activate:\n      on-profile: '{condition}'\n{rest}"
            );
            hosts("application.yml", &text)
        };
        let team = "  datasource:\n    url: jdbc:mysql://team-db:3306/app\n";
        assert_eq!(with("!prod", team), ["team-db"]);
        assert_eq!(with("!prod & !uat", team), ["team-db"]);
        // 这一段没有数据源，公共的那个大家都在用。
        assert_eq!(with("!prod", "  application:\n    name: a\n"), ["some-db"]);
        // 不激活 dev 的多半是生产；激活 prod 时 `!uat` 也成立。
        for condition in ["!dev", "!prod | !uat"] {
            assert_eq!(with(condition, team), ["some-db"], "{condition}");
        }
        // 最常见的是成对写：`prod` 一段，`!prod` 一段。
        let production = "---\nspring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://real-db:3306/app\n";
        for condition in ["!prod", "!prod & !uat"] {
            let pair = with(condition, &format!("{team}{production}"));
            assert_eq!(pair, ["team-db"], "{condition}");
        }
    }

    #[test]
    fn a_profile_that_cannot_be_read_counts_as_production() {
        for profiles in [
            "    active:\n      prod\n",
            "    active: >-\n      prod\n",
            "    active: dev,\n      prod\n",
            "    active: *env\n",
            "    active: &env prod\n",
        ] {
            let text = format!("{SOME_SOURCE}  profiles:\n{profiles}");
            assert!(hosts("application.yml", &text).is_empty(), "{text}");
        }
        let anchored = format!("{SOME_SOURCE}  profiles: &p\n    active: prod\n");
        assert!(hosts("application.yml", &anchored).is_empty());
        let imported =
            format!("{SOME_SOURCE}  config:\n    import: classpath:application-prod.yml\n");
        assert!(hosts("application.yml", &imported).is_empty());
        let document = "server:\n  port: 1\n---\nspring:\n  config:\n    activate:\n      on-profile:\n        prod\n  datasource:\n    url: jdbc:mysql://some-db:3306/app\n";
        assert!(hosts("application.yml", document).is_empty());
    }

    #[test]
    fn a_base_file_with_its_own_source_is_offered_after_the_development_one() {
        let text =
            |host: &str| format!("spring:\n  datasource:\n    url: jdbc:mysql://{host}:3306/app\n");
        let configs = found(
            "/project",
            &[
                (&format!("{RESOURCES}/application.yml"), &text("base-db")),
                (&format!("{RESOURCES}/application-dev.yml"), &text("dev-db")),
            ],
        );
        let hosts: Vec<_> = configs
            .into_iter()
            .filter_map(|config| config.source.host)
            .collect();
        assert_eq!(hosts, ["dev-db", "base-db"]);
    }

    #[test]
    fn the_folder_above_the_project_does_not_choose_the_first_source() {
        let configs = found(
            "/DevCode/app",
            &[
                ("a/src/main/resources/application-test.yml", SOME_SOURCE),
                ("b/src/main/resources/application-dev.yml", SOME_SOURCE),
            ],
        );
        assert!(configs[0].path.ends_with("application-dev.yml"));
    }

    #[test]
    fn documents_of_a_properties_file_are_kept_apart() {
        let text = |profile: &str| {
            format!(
                "spring.datasource.url=jdbc:mysql://dev-db:3306/app\n#---\nspring.config.activate.on-profile={profile}\nspring.datasource.url=jdbc:mysql://other-db:3306/app\n#---\nspring.config.activate.on-profile=test\nserver.port=9\n"
            )
        };
        // 激活 test 时用的是公共部分的地址，生产那段的不会混进来。
        assert_eq!(hosts("application.properties", &text("prod")), ["dev-db"]);
        assert_eq!(hosts("application.properties", &text("sit")), ["dev-db"]);
    }

    #[test]
    fn a_production_profile_is_seen_however_it_is_written() {
        for (file, text) in [
            (
                "application.properties",
                "spring.profiles.active[0]=prod\nspring.datasource.url=jdbc:mysql://x:3306/app\n",
            ),
            (
                "application.yml",
                "env: prod\nspring:\n  profiles:\n    active: ${env:dev}\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
            ),
            (
                "application.yml",
                "spring:\n  profiles:\n    active:\n      - common\n      - prod\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
            ),
            (
                "application.yml",
                "spring: {profiles: {active: prod}}\napp:\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
            ),
        ] {
            assert!(hosts(file, text).is_empty(), "{text}");
        }
    }

    #[test]
    fn one_profile_is_chosen_when_every_document_has_one() {
        let text = "spring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: sit\n  datasource:\n    url: jdbc:mysql://sit-db:3306/app\n";
        assert_eq!(hosts("application.yml", text), ["dev-db"]);
    }

    #[test]
    fn a_named_production_source_is_passed_over() {
        let text = |primary: &str| {
            format!(
                "spring:\n  datasource:\n    dynamic:\n      primary: {primary}\n      datasource:\n        archive:\n          url: jdbc:mysql://archive-db:3306/app\n        prod:\n          url: jdbc:mysql://prod-db:3306/app\n        test:\n          url: jdbc:mysql://test-db:3306/app\n"
            )
        };
        assert_eq!(
            hosts("application.yml", &text("test")),
            ["test-db", "archive-db"]
        );
        assert_eq!(
            hosts("application.yml", &text("prod")),
            ["archive-db", "test-db"]
        );
        let only = "spring:\n  datasource:\n    dynamic:\n      datasource:\n        prod:\n          url: jdbc:mysql://prod-db:3306/app\n";
        assert!(hosts("application.yml", only).is_empty());
    }

    #[test]
    fn placeholders_use_the_properties_of_the_file() {
        let text = "db:\n  host: 10.0.0.5\nspring:\n  datasource:\n    url: jdbc:mysql://${db.host:localhost}:${DB_PORT:3307}/app\n";
        assert_eq!(hosts("application-dev.yml", text), ["10.0.0.5"]);
        // 互相引用、层层翻倍时要能停下来。
        let mut values = BTreeMap::from([("loop".to_owned(), "${loop}".to_owned())]);
        for i in 0..30 {
            values.insert(format!("k{i}"), format!("${{k{0}}}${{k{0}}}", i + 1));
        }
        assert!(expand_placeholders("${loop}", &values).is_err());
        assert!(expand_placeholders("${k0}", &values).is_err());
    }

    #[test]
    fn a_changed_configuration_is_not_run_on_the_old_connection() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let path = format!("/project/{RESOURCES}/application-dev.yml");
        mock.add_file(&path, SOME_SOURCE);
        let project = mock.invocation().project().unwrap();
        let config = discover_configs(&project).unwrap().remove(0);
        let connected = |target: &str| {
            mock.add_file(
                ".openidea/data-sources.toml",
                &format!(
                    "[[data-source]]\nid = \"host-id\"\nname = \"{}\"\ndriver = \"mysql\"\npluginSourceId = \"{target}\"\n\n[data-source.options]\npluginSourceId = \"no\"\n",
                    config.source.name
                ),
            );
            mock.set_connected_data_sources(
                "/project",
                vec![ConnectedDataSource {
                    source_id: "host-id".into(),
                    name: config.source.name.clone(),
                    driver: "mysql".into(),
                    database: Some("app".into()),
                }],
            );
            let choices = crate::project::data_source_choices(&project);
            assert_eq!(choices.len(), 1);
            choices[0].connected
        };
        assert!(connected(&config.source.id));
        assert!(!connected("mybatisx-sql-0123456789abcdef-old"));
    }

    /// 每个数据源的名称和主机。
    fn sources(file: &str, text: &str) -> Vec<(String, String)> {
        found("/project", &[(&format!("{RESOURCES}/{file}"), text)])
            .into_iter()
            .map(|config| {
                let name = config.source.name.replace(super::SOURCE_NAME_PREFIX, "");
                (name, config.source.host.unwrap_or_default())
            })
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(name, host)| ((*name).to_owned(), (*host).to_owned()))
            .collect()
    }

    const DYNAMIC: &str = "spring:
  datasource:
    username: shared
    password: shared-secret
    dynamic:
      primary: master
      datasource:
        archive:
          url: jdbc:mysql://archive-db:3306/app
        master:
          url: jdbc:mysql://master-db:3306/app
        online:
          url: jdbc:mysql://online-db:3306/app
        slave:
          url: jdbc:mysql://slave-db:3306/app
          username: reader
          password: slave-secret
";

    #[test]
    fn every_named_source_of_a_file_is_offered_under_its_own_name() {
        assert_eq!(
            sources("application-dev.yml", DYNAMIC),
            pairs(&[
                ("application-dev.yml", "master-db"),
                ("application-dev.yml · archive", "archive-db"),
                ("application-dev.yml · slave", "slave-db"),
            ])
        );
        // 若依的写法，没启用的从库地址是空的。
        let druid = "spring:\n  datasource:\n    druid:\n      master:\n        url: jdbc:mysql://m:3306/app\n      slave:\n        enabled: false\n        url:\n      report:\n        url: jdbc:mysql://r:3306/app\n";
        assert_eq!(
            sources("application-dev.yml", druid),
            pairs(&[
                ("application-dev.yml", "m"),
                ("application-dev.yml · report", "r"),
            ])
        );
        let separate = "order:\n  datasource:\n    url: jdbc:mysql://o:3306/app\nuser:\n  datasource:\n    url: jdbc:mysql://u:3306/app\n";
        assert_eq!(
            sources("application-dev.yml", separate),
            pairs(&[
                ("application-dev.yml", "o"),
                ("application-dev.yml · user", "u")
            ])
        );
        // 连接池里写的和外层是同一个数据源。
        let pooled = "spring:\n  datasource:\n    url: jdbc:mysql://outer:3306/app\n    hikari:\n      jdbc-url: jdbc:mysql://inner:3306/app\n";
        assert_eq!(
            sources("application-dev.yml", pooled),
            pairs(&[("application-dev.yml", "inner")])
        );
    }

    #[test]
    fn named_sources_have_their_own_ids_and_never_share_a_password() {
        let configs = found(
            "/project",
            &[(&format!("{RESOURCES}/application-dev.yml"), DYNAMIC)],
        );
        let [master, archive, slave] = configs.as_slice() else {
            panic!("{configs:?}");
        };
        // 主数据源的 id 和以前一样，IDE 里存的密码不用重新填。
        let path = format!("{RESOURCES}/application-dev.yml");
        assert!(master.source.id.starts_with(&source_id_prefix(&path)));
        assert_eq!(master.password.as_deref(), Some("shared-secret"));
        assert_eq!(archive.password, None);
        assert_eq!(archive.source.user, None);
        assert_eq!(slave.source.user.as_deref(), Some("reader"));

        // 连接其中一个，不会把同一个文件里的别的数据源当成旧的删掉。
        let host = FakeHost::default();
        for config in [master, slave, archive] {
            connect_config(&host, config).unwrap();
        }
        assert_eq!(host.sources.borrow().len(), 3);
        assert_eq!(host.passwords.borrow().len(), 2);

        let keys: BTreeSet<_> = configs.iter().map(SqlConfig::key).collect();
        assert_eq!(keys.len(), 3);
        assert!(keys.contains(&format!("/project/{path}")));
    }

    /// 每个数据源的名称、主机、用户名和密码。
    fn logins(files: &[(&str, &str)]) -> Vec<[String; 4]> {
        let files: Vec<_> = files
            .iter()
            .map(|(file, text)| (format!("{RESOURCES}/{file}"), *text))
            .collect();
        let files: Vec<_> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        found("/project", &files)
            .into_iter()
            .map(|config| {
                [
                    config.source.name.replace(super::SOURCE_NAME_PREFIX, ""),
                    config.source.host.unwrap_or_default(),
                    config.source.user.unwrap_or_default(),
                    config.password.unwrap_or_default(),
                ]
            })
            .collect()
    }

    #[test]
    fn sources_in_a_yaml_list_never_share_a_password() {
        let first = "name: a\n        url: jdbc:mysql://a-db:3306/app\n        username: ua\n        password: secret-a\n";
        let rest = "      - name: b\n        url: jdbc:mysql://b-db:3306/app\n      - name: prod\n        url: jdbc:mysql://real-db:3306/app\n      - env: online\n        url: jdbc:mysql://real-db:3306/app\n      - name: c\n        url: jdbc:mysql://c-db:3306/app\n        username: root\n        password:\n";
        for text in [
            format!("app:\n  config:\n    datasources:\n      - {first}{rest}"),
            // `-` 单独一行。
            format!("app:\n  config:\n    datasources:\n      -\n        {first}{rest}"),
            // 和上一级的键对齐，后面还有别的键。
            format!("app:\n  config:\n      datasources:\n      - {first}{rest}      other: 1\n"),
        ] {
            assert_eq!(
                logins(&[("application-dev.yml", &text)]),
                [
                    ["application-dev.yml", "a-db", "ua", "secret-a"],
                    ["application-dev.yml · b", "b-db", "", ""],
                    ["application-dev.yml · c", "c-db", "root", ""],
                ],
                "{text}"
            );
        }
        // 没有名字的用位置区分；连接池里写的只属于这一项。
        let unnamed = "spring:\n  datasource:\n    list:\n    - url: jdbc:mysql://a-db:3306/app\n      hikari:\n        username: ua\n        password: secret-a\n    - url: jdbc:mysql://b-db:3306/app\n";
        assert_eq!(
            logins(&[("application-dev.yml", unnamed)]),
            [
                ["application-dev.yml", "a-db", "ua", "secret-a"],
                ["application-dev.yml · list[1]", "b-db", "", ""],
            ]
        );
    }

    #[test]
    fn an_empty_password_replaces_the_one_of_the_base_file() {
        let base = "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://base-db:3306/app\n    username: admin\n    password: secret-base\n";
        let dev = "  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n    username: root\n    password:";
        for empty in ["", " # 没有", " ~", " null", " ''"] {
            for end in [
                "\n",
                "\n    driver-class-name: x\n",
                "\n\n# 完\nserver:\n  port: 1\n",
            ] {
                let file = format!("spring:\n{dev}{empty}{end}");
                assert_eq!(
                    logins(&[("application.yml", base), ("application-dev.yml", &file)]),
                    [["application-dev.yml", "dev-db", "root", ""]],
                    "{file}"
                );
                let document = format!("{base}---\nspring:\n  profiles: dev\n{dev}{empty}{end}");
                assert_eq!(
                    logins(&[("application.yml", &document)]),
                    [["application.yml", "dev-db", "root", ""]],
                    "{document}"
                );
            }
        }
    }

    #[test]
    fn what_yaml_only_refers_to_is_not_sent_as_a_password() {
        for (written, expected) in [
            ("*pw", ""),
            ("~", ""),
            ("null", ""),
            ("&own p", "p"),
            ("'*pw'", "*pw"),
            ("'~'", "~"),
        ] {
            let text = format!(
                "secret: &pw S3cret\nspring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n    password: {written}\n"
            );
            assert_eq!(
                logins(&[("application-dev.yml", &text)]),
                [["application-dev.yml", "db", "u", expected]],
                "{written}"
            );
        }
        // `db.password` 是别的东西的密码。
        let other = "db:\n  password: other\nspring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n";
        assert_eq!(
            logins(&[("application-dev.yml", other)]),
            [["application-dev.yml", "db", "u", ""]]
        );
    }

    #[test]
    fn named_sources_keep_their_name_when_modules_share_a_file_name() {
        let name = |module: &str| format!("{module}/config/application-dev.yml");
        let configs = found(
            "/project",
            &[
                ("src/main/resources/application-dev.yml", DYNAMIC),
                ("src/main/resources/sub/application-dev.yml", DYNAMIC),
                (&name("a"), DYNAMIC),
            ],
        );
        let names: BTreeSet<_> = configs.iter().map(|c| c.source.name.clone()).collect();
        assert_eq!(names.len(), configs.len(), "{names:?}");
        assert_eq!(names.iter().filter(|n| n.ends_with(" · slave")).count(), 3);
    }

    #[test]
    fn usual_ways_to_write_a_source_are_understood() {
        for (file, text) in [
            (
                "application-dev.yml",
                "spring:\n  datasource:\n    url: jdbc:p6spy:mysql://db:3306/app?useSSL=false\n    username: u\n    password: p\n",
            ),
            (
                "application-dev.yml",
                "spring:\n  datasource:\n    jdbcUrl: jdbc:mysql:replication://db:3306,other:3306/app\n    username: u\n    password: p\n",
            ),
            (
                "application-dev.yml",
                "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    druid:\n      username: u\n      password: p\n",
            ),
            (
                "application-dev.yml",
                "spring:\n  datasource:\n    order:\n      jdbc-url: jdbc:mysql://db:3306/app\n      hikari:\n        username: u\n        password: p\n",
            ),
            (
                "application-dev.properties",
                "# 由工具导出\nspring.datasource.url=jdbc\\:mysql\\://db\\:3306/app\nspring.datasource.username : u\nspring.datasource.password p\n",
            ),
        ] {
            let configs = found("/project", &[(&format!("{RESOURCES}/{file}"), text)]);
            assert_eq!(configs.len(), 1, "{text}");
            let config = &configs[0];
            assert_eq!(config.source.host.as_deref(), Some("db"), "{text}");
            assert_eq!(config.source.port, Some(3306), "{text}");
            assert_eq!(config.source.database.as_deref(), Some("app"), "{text}");
            assert_eq!(config.source.user.as_deref(), Some("u"), "{text}");
            assert_eq!(config.password.as_deref(), Some("p"), "{text}");
        }
    }

    #[test]
    fn properties_are_unescaped_like_java_does() {
        let values = parse_properties(
            "a=x\\\\y\\u0021\nb = 1\\\n   2\\\\\nc\\:d=\"q\"\n  ! note\ne=C:\\\\tmp\nf=\\u12\n空 = 值\n",
        );
        let expected = [
            ("a", "x\\y!"),
            ("b", "12\\"),
            ("c:d", "\"q\""),
            ("e", "C:\\tmp"),
            ("f", "\\u12"),
            ("空", "值"),
        ];
        for (key, value) in expected {
            assert_eq!(values[key], value, "{key}");
        }
        assert_eq!(values.len(), expected.len());
    }

    #[test]
    fn an_encrypted_password_is_treated_as_missing() {
        let text = |password: &str| {
            format!(
                "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    password: {password}\n"
            )
        };
        for password in ["ENC(abcDEF==)", "'{cipher}0a1b'"] {
            let config = parse_config(DEV_YML, &text(password)).unwrap();
            assert_eq!(config.password, None, "{password}");
            // 用户在 IDE 里填的密码不会被密文盖掉。
            let host = FakeHost::default();
            host.set_credential(&config.source.id, "typed").unwrap();
            connect_config(&host, &config).unwrap();
            let logins = host.logins.borrow();
            assert_eq!(*logins, [("db".to_owned(), Some("typed".to_owned()))]);
        }
        let druid = format!(
            "{}    druid:\n      connection-properties: config.decrypt=true;config.decrypt.key=k\n",
            text("abcDEF==")
        );
        assert_eq!(parse_config(DEV_YML, &druid).unwrap().password, None);
        let plain = parse_config(DEV_YML, &text("ENCODED")).unwrap();
        assert_eq!(plain.password.as_deref(), Some("ENCODED"));
    }

    #[test]
    fn errors_about_a_url_never_show_what_is_in_it() {
        let error = |url: &str| {
            let mock = MockHost::install();
            mock.add_file(
                &format!("/project/{DEV_YML}"),
                &format!("spring:\n  datasource:\n    url: {url}\n"),
            );
            discover_configs(&mock.invocation().project().unwrap())
                .unwrap_err()
                .to_string()
        };
        for url in [
            "jdbc:dm://db:5236/app?user=SYSDBA&password=S3cret",
            "jdbc:mysql:thin//root:S3cret@db/app",
            "root:S3cret@db:3306/app",
            "jdbc:mysql://${HOST:3306/app?password=S3cret",
            "ENC(S3cret)",
            // MySQL 驱动也认这种写法，密码就在地址里。
            "jdbc:mysql://address=(host=db)(port=3306)(user=root)(password=S3cret)/app",
            "jdbc:mysql://(password=S3cret,host=db,port=3306)/app",
            "jdbc:mysql://[(host=db,password=S3cret)]/app",
            // 密码里的 `/` 没有转义。
            "jdbc:mysql://root:S3cret/x@db:3306/app",
        ] {
            let error = error(url);
            assert!(!error.contains("S3cret"), "{error}");
            assert!(error.contains("application-dev.yml"), "{error}");
        }
        assert!(error("jdbc:dm://db:5236/app").contains("jdbc:dm"));
    }

    #[test]
    fn an_unreadable_configuration_does_not_hide_the_others() {
        let mock = MockHost::install();
        // 带 `..` 的路径列得出来，读的时候会被宿主拒绝。
        let unreadable = "/project/a/../application-dev.yml";
        mock.add_file(unreadable, SOME_SOURCE);
        let project = mock.invocation().project().unwrap();
        assert!(project.read_file(unreadable).is_err());
        let error = discover_configs(&project).unwrap_err().to_string();
        assert!(error.contains(unreadable), "{error}");
        mock.add_file(&format!("/project/{DEV_YML}"), SOME_SOURCE);
        assert_eq!(discover_configs(&project).unwrap().len(), 1);
    }

    #[test]
    fn schema_and_required_encryption_reach_the_host() {
        let source = |url: &str| {
            let text = format!("spring:\n  datasource:\n    url: {url}\n    username: u\n");
            parse_config(DEV_YML, &text).unwrap().source
        };
        let schema =
            source("jdbc:postgresql://db:5432/app?currentSchema=biz&stringtype=unspecified");
        assert_eq!(
            schema.options,
            [("search_path".to_owned(), "biz".to_owned())]
        );
        assert_eq!(schema.url, None);

        for (url, expected) in [
            (
                "jdbc:postgresql://root:S3cret@db:5432/a%20b?sslmode=verify-full&sslrootcert=/ca/root.crt&password=S3cret",
                "jdbc:postgresql://db:5432/a%2520b?sslmode=verify-full&sslrootcert=%2Fca%2Froot.crt",
            ),
            (
                "jdbc:postgresql://[::1]:5432/app?ssl=true",
                "jdbc:postgresql://[::1]:5432/app?sslmode=verify-full",
            ),
            (
                "jdbc:postgresql://db/app?ssl=true&sslfactory=org.postgresql.ssl.NonValidatingFactory",
                "jdbc:postgresql://db/app?sslmode=require",
            ),
            (
                "jdbc:mysql://db:3306/app?useSSL=true&requireSSL=true",
                "jdbc:mysql://db:3306/app?sslmode=require",
            ),
            (
                "jdbc:mysql://db:3306/app?sslMode=VERIFY_IDENTITY",
                "jdbc:mysql://db:3306/app?sslmode=verify-full",
            ),
            (
                "jdbc:sqlserver://db:1433;databaseName=a;encrypt=true;trustServerCertificate=false",
                "jdbc:sqlserver://db:1433/a?sslmode=verify-full",
            ),
        ] {
            assert_eq!(source(url).url.as_deref(), Some(expected), "{url}");
        }
        // 没有要求加密的照旧，由宿主自己协商。
        for url in [
            "jdbc:mysql://db:3306/app?useSSL=false&serverTimezone=UTC",
            "jdbc:mysql://db:3306/app?useSSL=true",
            "jdbc:postgresql://db:5432/app?sslmode=prefer",
            "jdbc:sqlserver://db:1433;databaseName=a;encrypt=true;trustServerCertificate=true",
        ] {
            assert_eq!(source(url).url, None, "{url}");
        }
    }

    #[test]
    fn a_refused_login_is_not_repeated() {
        /// 拒绝登录，或者连上了却认不出是哪个连接。
        struct Failing {
            refuses: bool,
            logins: RefCell<u32>,
        }
        impl SourceHost for Failing {
            fn owned_sources(&self) -> Result<Vec<String>, Error> {
                Ok(vec![])
            }
            fn upsert(&self, _: &SqlConfig) -> Result<(), Error> {
                Ok(())
            }
            fn remove(&self, _: &str) -> Result<(), Error> {
                Ok(())
            }
            fn set_credential(&self, _: &str, _: &str) -> Result<(), Error> {
                Ok(())
            }
            fn gave_credential(&self, _: &str, _: &str) -> bool {
                false
            }
            fn live(&self, _: &PluginDataSource) -> Result<Option<String>, Error> {
                Ok(None)
            }
            fn connect(&self, _: &str) -> Result<(), Error> {
                *self.logins.borrow_mut() += 1;
                if self.refuses {
                    return Err(Error::Invalid("Access denied".into()));
                }
                Ok(())
            }
            fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
                Ok(vec![])
            }
        }
        let logins = |refuses: bool| {
            let host = Failing {
                refuses,
                logins: RefCell::default(),
            };
            let error = connect_config(&host, &postgres("db", "")).unwrap_err();
            assert_eq!(error.to_string().contains("Access denied"), refuses);
            host.logins.into_inner()
        };
        assert_eq!(logins(true), 1);
        assert_eq!(logins(false), 2);
    }

    #[test]
    fn a_single_file_with_a_production_document_still_offers_development() {
        let documents = |active: &str, last: &str| {
            format!(
                "{active}server:\n  port: 1\n---\nspring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: '{last}'\n  datasource:\n    url: jdbc:mysql://last-db:3306/app\n"
            )
        };
        let active = "spring:\n  profiles:\n    active: test\n";
        for last in ["prod", "!dev & !test", "online", "prod | dr"] {
            assert_eq!(hosts("application.yml", &documents("", last)), ["dev-db"]);
            assert_eq!(
                hosts("application.yml", &documents(active, last)),
                ["test-db"]
            );
        }
        // 只有公共部分和生产：公共部分多半就是生产在用的。
        let shared = format!(
            "{SOME_SOURCE}---\nspring:\n  profiles: prod\n  datasource:\n    password: x\n"
        );
        assert!(hosts("application.yml", &shared).is_empty());
        assert!(hosts("application.yml", &format!("{active}---\n{shared}")).is_empty());
    }

    #[test]
    fn documents_for_another_profile_do_not_leak_into_a_profile_file() {
        let base = "spring:\n  profiles:\n    active: dev\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n";
        let path = |file: &str| format!("{RESOURCES}/{file}");
        let configs = found(
            "/project",
            &[
                (&path("application.yml"), base),
                (&path("application-test.yml"), "server:\n  port: 1\n"),
            ],
        );
        let test = configs
            .iter()
            .find(|config| config.path.ends_with("application-test.yml"))
            .unwrap();
        assert_eq!(test.source.host.as_deref(), Some("test-db"));
    }

    #[test]
    fn profile_groups_count_only_when_they_are_active() {
        let base = |active: &str| {
            format!(
                "spring:\n  profiles:\n    active: {active}\n    group:\n      dev: devdb\n      hc:\n        - common\n        - proddb\n      prod: proddb\n  datasource:\n    username: shared\n"
            )
        };
        let configs = |active: &str| {
            let base = base(active);
            found(
                "/project",
                &[
                    (&format!("{RESOURCES}/application.yml"), base.as_str()),
                    (&format!("{RESOURCES}/application-devdb.yml"), SOME_SOURCE),
                ],
            )
            .into_iter()
            .map(|config| (config.source.name, config.source.user))
            .collect::<Vec<_>>()
        };
        let user = Some("shared".to_owned());
        let dev = configs("dev");
        assert!(dev.contains(&("MyBatisX / application.yml (dev, devdb)".to_owned(), user)));
        // hc 会带上 proddb，公共文件整个不用。
        assert!(configs("hc").iter().all(|(_, user)| user.is_none()));
    }

    #[test]
    fn a_production_bootstrap_also_rules_out_the_application_file() {
        let offered = |active: &str| {
            let bootstrap = format!("spring:\n  profiles:\n    active: {active}\n");
            found(
                "/project",
                &[
                    (&format!("{RESOURCES}/bootstrap.yml"), bootstrap.as_str()),
                    (&format!("{RESOURCES}/application.yml"), SOME_SOURCE),
                    (&format!("{RESOURCES}/application-dev.yml"), SOME_SOURCE),
                    ("other/src/main/resources/application.yml", SOME_SOURCE),
                ],
            )
            .len()
        };
        assert_eq!(offered("dev"), 3);
        assert_eq!(offered("prod"), 2);
    }

    #[test]
    fn a_production_profile_split_over_two_base_files_is_seen() {
        let base = format!("{SOME_SOURCE}  profiles:\n    active: ${{env:dev}}\n");
        let offered = |env: &str| {
            let properties = format!("env={env}\n");
            found(
                "/project",
                &[
                    (&format!("{RESOURCES}/application.yml"), base.as_str()),
                    (
                        &format!("{RESOURCES}/application.properties"),
                        properties.as_str(),
                    ),
                ],
            )
            .len()
        };
        assert_eq!(offered("test"), 1);
        assert_eq!(offered("prod"), 0);
    }

    #[test]
    fn a_url_that_points_to_a_production_property_is_left_out() {
        let text = |name: &str| {
            format!(
                "db:\n  prod:\n    url: jdbc:mysql://prod-db:3306/app\n  dev:\n    url: jdbc:mysql://dev-db:3306/app\nspring:\n  datasource:\n    url: ${{db.{name}.url}}\n"
            )
        };
        assert!(hosts("application.yml", &text("prod")).is_empty());
        assert_eq!(hosts("application.yml", &text("dev")), ["dev-db"]);
        assert!(hosts("application.yml", &text("${ENV:prod}")).is_empty());
    }

    /// 语句放进 `<select id="q">` 后，表单要问的参数。
    fn asked(body: &str) -> Vec<String> {
        let source = format!("<mapper namespace=\"a.M\"><select id=\"q\">{body}</select></mapper>");
        let mapper = parse_mapper(&source).unwrap();
        collect_statement_params(&source, &mapper, mapper.statement("q").unwrap())
            .into_iter()
            .map(|param| param.name)
            .collect()
    }

    #[test]
    fn an_object_with_a_null_check_is_asked_for_by_its_fields() {
        let body =
            "select 1<if test=\"req != null and req.name != null\"> where n = #{req.name}</if>";
        assert_eq!(asked(body), ["req.name"]);
        let source = format!("<mapper namespace=\"a.M\"><select id=\"q\">{body}</select></mapper>");
        let mapper = parse_mapper(&source).unwrap();
        let statement = mapper.statement("q").unwrap();
        let specs = collect_statement_params(&source, &mapper, statement);
        let render = |value: &str| {
            let fields = json!({"req.name": {"type": "string", "value": value}});
            let params = form_parameters(&specs, &fields).unwrap();
            render_with_mapper(&source, &mapper, statement, &params).unwrap()
        };
        assert_eq!(render("bob"), "select 1 where n = 'bob'");
        assert_eq!(render(""), "select 1");
        assert_eq!(asked("<if test=\"req != null\">#{id}</if>"), ["id", "req"]);
        assert_eq!(
            asked(
                "<if test=\"ids != null and ids.size > 0\"><foreach collection=\"ids\" item=\"i\">#{i}</foreach></if>"
            ),
            ["ids"]
        );
    }

    #[test]
    fn a_bind_is_asked_for_by_the_parameters_in_its_value() {
        assert_eq!(
            asked("<bind name=\"pattern\" value=\"'%' + req.name + '%'\"/>where a like #{pattern}"),
            ["req.name"]
        );
        // 和参数同名：要问的就是它。
        assert_eq!(
            asked("<bind name=\"name\" value=\"'%' + name + '%'\"/>where a like #{name}"),
            ["name"]
        );
        // 后面的 bind 和子标签里都能用前面的；写在前面的还是外面的参数。
        assert_eq!(
            asked(
                "#{b} <bind name=\"a\" value=\"x\"/><bind name=\"b\" value=\"a + y\"/><if test=\"b != null\">#{a} #{b}</if>"
            ),
            ["b", "x", "y"]
        );
        // 在子标签里定义的，对后面也有效。
        assert_eq!(
            asked("<if test=\"n != null\"><bind name=\"p\" value=\"n\"/></if>#{p}"),
            ["n"]
        );
    }

    #[test]
    fn text_fixed_by_an_include_property_is_not_an_interpolation() {
        let safe = |fragment: &str, property: &str, before: &str| {
            let source = format!(
                "<mapper namespace=\"a.M\"><sql id=\"cols\">{fragment}</sql><select id=\"q\">{before}select <include refid=\"cols\"><property name=\"a\" value=\"{property}\"/></include> from t u</select></mapper>"
            );
            let mapper = parse_mapper(&source).unwrap();
            ensure_safe_statement(&source, &mapper, mapper.statement("q").unwrap()).is_ok()
        };
        assert!(safe("${a}.id, ${ a }.name", "u", ""));
        assert!(!safe("${a}.id, ${b}.name", "u", ""));
        assert!(!safe("${a}.id", "${user}", ""));
        // 同名的循环变量或 bind 变量是用户填的值。
        assert!(!safe(
            "<foreach collection=\"ids\" item=\"a\">${a}</foreach>",
            "u",
            ""
        ));
        assert!(!safe("${a}.id", "u", "<bind name=\"a\" value=\"x\"/>"));
        // 出了 include 就不是写死的了。
        assert!(!safe("${a}.id", "u", "${a}"));
    }

    #[test]
    fn numbers_that_cannot_be_passed_exactly_are_refused() {
        let specs = |kind| {
            [SqlParamSpec {
                name: "n".into(),
                default_type: kind,
            }]
        };
        let number = |value: &str| {
            form_parameters(
                &specs(SqlParamType::Number),
                &json!({"n": {"type": "number", "value": value}}),
            )
        };
        for exact in [
            "0",
            "-0.0",
            "7",
            "-1.50",
            "1e3",
            "0.000001",
            "18446744073709551615",
            "1234567890.12345",
        ] {
            assert!(number(exact).is_ok(), "{exact}");
        }
        for lossy in ["1234567890.123456789", "123456789012345678901234567890"] {
            let error = number(lossy).unwrap_err().to_string();
            assert!(error.contains(lossy), "{error}");
        }
        let array = |value: &str| {
            form_parameters(
                &specs(SqlParamType::Array),
                &json!({"n": {"type": "array", "value": value}}),
            )
        };
        assert!(array("[1, 2.5, -3e2]").is_ok());
        assert!(array(r#"["1234567890.123456789", "a\"1234567890.123456789", 1]"#).is_ok());
        assert!(array("[1, 1234567890.123456789]").is_err());
    }
}
