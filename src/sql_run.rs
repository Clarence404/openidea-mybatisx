//! Mapper XML SQL 执行：读取项目配置、建立插件数据源并执行当前语句。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::{
    ConnectedDataSource, Error, Invocation, NotificationLevel, PluginDataSource, host,
};
use serde_json::{Map, Value, json};

use crate::sql_preview::render_with_mapper;
use crate::xml::{MapperXml, XmlNode, param_refs, parse_mapper};

#[derive(Clone, Debug)]
struct SqlConfig {
    path: String,
    source: PluginDataSource,
    password: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SqlParamType {
    String,
    Array,
}

impl SqlParamType {
    fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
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
    source: String,
    mapper: MapperXml,
    statement: XmlNode,
    configs: Vec<SqlConfig>,
    params: Vec<SqlParamSpec>,
}

impl PendingSqlRun {
    pub fn has_parameters(&self) -> bool {
        !self.params.is_empty()
    }
}

pub struct SqlExecution {
    pub message: String,
    pub payload: Value,
}

/// 从当前 XML 光标或行号槽参数中准备 Mapper 语句，统一交由运行配置弹窗确认后执行。
pub fn start_at_caret(ctx: &Invocation, argument: Option<&str>) -> Result<PendingSqlRun, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper XML".into()))?;
    if editor.language() != "xml" {
        return Err(Error::Invalid("请在 Mapper XML 语句中运行此命令".into()));
    }
    let doc = editor.document()?;
    let mapper = parse_mapper(&doc.text).ok_or_else(|| Error::Invalid("不是 Mapper XML".into()))?;
    let statement = select_statement(&doc.text, &mapper, editor.selections()?, argument)?;
    ensure_safe_statement(&doc.text, &mapper, statement)?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;

    let params = collect_statement_params(&doc.text, &mapper, statement);
    let configs = discover_configs(&project)?;
    ensure_configs(&configs)?;
    Ok(PendingSqlRun {
        source: doc.text.clone(),
        mapper: mapper.clone(),
        statement: statement.clone(),
        configs,
        params,
    })
}

/// 生成参数表单初始化数据，默认选中排序后的第一个配置。
pub fn dialog_payload(pending: &PendingSqlRun) -> Value {
    json!({
        "op": "init",
        "statementId": pending.statement.attr_value("id").unwrap_or("SQL"),
        "statementTag": pending.statement.tag.to_ascii_lowercase(),
        "sqlPreview": statement_sql_preview(&pending.source, &pending.statement),
        "params": pending.params.iter().map(|param| json!({
            "name": param.name,
            "type": param.default_type.as_str(),
            "value": "",
        })).collect::<Vec<_>>(),
        "configs": pending.configs.iter().enumerate().map(|(index, config)| json!({
            "path": config.path,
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
        .find(|config| config.path == config_path)
        .ok_or_else(|| Error::Invalid("请选择有效的 SQL 连接配置文件".into()))?;
    let params = form_parameters(&pending.params, fields)?;
    let sql = render_with_mapper(
        &pending.source,
        &pending.mapper,
        &pending.statement,
        &params,
    )?;
    ensure_readonly_query(&sql)?;
    execute_rendered(ctx, &pending.statement, &sql, config)
}

/// 校验语句标签为 `<select>` 且自身及 `<include>` 片段不包含 `${}` 文本直拼占位符。
fn ensure_safe_statement(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
) -> Result<(), Error> {
    if !statement.tag.eq_ignore_ascii_case("select") {
        return Err(Error::Invalid(
            "当前语句不支持运行，仅支持执行 SELECT 查询语句".into(),
        ));
    }
    ensure_no_raw_interpolation(source, mapper, statement, 0)
}

/// 递归检查语句与 `<include>` 片段中是否存在 `${}`，阻止任意文本拼接注入。
fn ensure_no_raw_interpolation(
    source: &str,
    mapper: &MapperXml,
    node: &XmlNode,
    depth: usize,
) -> Result<(), Error> {
    if depth > 16 {
        return Err(Error::Invalid("include 嵌套超过 16 层".into()));
    }
    if node.tag == "include" {
        for child in &node.children {
            if child.tag == "property"
                && let Some(value) = child.attr_value("value")
                && contains_raw_interpolation(value)
            {
                return Err(Error::Invalid(
                    "安全限制：不支持运行包含 ${} 文本拼接占位符的语句，请改用 #{} 参数占位符"
                        .into(),
                ));
            }
        }
        if let Some(refid) = node.attr_value("refid")
            && let Some(fragment) = mapper
                .fragments
                .iter()
                .find(|fragment| fragment.attr_value("id") == Some(refid))
        {
            ensure_no_raw_interpolation(source, mapper, fragment, depth + 1)?;
        }
        return Ok(());
    }
    if node.self_closing {
        return Ok(());
    }
    let Some((open_end, close_start)) = node_inner_bounds(source, node) else {
        return Ok(());
    };
    let mut cursor = open_end;
    for child in &node.children {
        if child.start < cursor || child.end > close_start {
            continue;
        }
        if contains_raw_interpolation(&strip_xml_comments(&source[cursor..child.start])) {
            return Err(Error::Invalid(
                "安全限制：不支持运行包含 ${} 文本拼接占位符的语句，请改用 #{} 参数占位符".into(),
            ));
        }
        ensure_no_raw_interpolation(source, mapper, child, depth)?;
        cursor = child.end;
    }
    if contains_raw_interpolation(&strip_xml_comments(&source[cursor..close_start])) {
        return Err(Error::Invalid(
            "安全限制：不支持运行包含 ${} 文本拼接占位符的语句，请改用 #{} 参数占位符".into(),
        ));
    }
    Ok(())
}

fn contains_raw_interpolation(text: &str) -> bool {
    text.contains("${")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SqlToken {
    Word(String),
    QuotedIdent,
    StringLiteral,
    Semicolon,
    LParen,
    RParen,
    Dot,
    Other,
}

/// 严格校验渲染后的最终 SQL 为单条只读查询语句，阻止写操作、多语句及行锁子句。
fn ensure_readonly_query(sql: &str) -> Result<(), Error> {
    let mut tokens = tokenize_sql(sql)?;
    if matches!(tokens.last(), Some(SqlToken::Semicolon)) {
        tokens.pop();
    }
    if tokens.is_empty() {
        return Err(Error::Invalid("SQL 语句为空".into()));
    }
    if tokens.contains(&SqlToken::Semicolon) {
        return Err(Error::Invalid(
            "安全限制：仅允许执行单条只读查询，不支持多语句 SQL".into(),
        ));
    }
    let first_non_paren = tokens
        .iter()
        .find(|token| !matches!(token, SqlToken::LParen));
    let Some(SqlToken::Word(leading)) = first_non_paren else {
        return Err(Error::Invalid(
            "安全限制：仅允许执行 SELECT / WITH 只读查询语句".into(),
        ));
    };
    if !matches!(leading.as_str(), "SELECT" | "WITH") {
        return Err(Error::Invalid(format!(
            "安全限制：仅允许执行 SELECT / WITH 只读查询，已拒绝 {leading} 语句"
        )));
    }
    if leading == "WITH"
        && !tokens
            .iter()
            .any(|token| matches!(token, SqlToken::Word(w) if w == "SELECT"))
    {
        return Err(Error::Invalid(
            "安全限制：WITH 查询必须包含只读 SELECT 语句".into(),
        ));
    }
    for (index, token) in tokens.iter().enumerate() {
        let SqlToken::Word(word) = token else {
            continue;
        };
        let prev = index.checked_sub(1).and_then(|i| tokens.get(i));
        if matches!(prev, Some(SqlToken::Dot)) {
            continue;
        }
        let next = tokens.get(index + 1);
        match word.as_str() {
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "UPSERT" | "CREATE" | "ALTER" | "DROP"
            | "RENAME" | "GRANT" | "REVOKE" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "CALL"
            | "EXEC" | "EXECUTE" | "COPY" | "LOAD" | "IMPORT" | "PRAGMA" | "VACUUM" | "ATTACH"
            | "DETACH" | "INTO" | "OUTFILE" | "DUMPFILE" | "LOCK" | "UNLOCK" => {
                return Err(Error::Invalid(format!(
                    "安全限制：只读查询中禁止使用 {word} 关键字"
                )));
            }
            "SET" => {
                // 允许 CAST(... AS CHAR CHARACTER SET utf8mb4) 中的字符集声明。
                if !matches!(prev, Some(SqlToken::Word(prev_word)) if prev_word == "CHARACTER") {
                    return Err(Error::Invalid(
                        "安全限制：只读查询中禁止使用 SET 关键字".into(),
                    ));
                }
            }
            "REPLACE" | "TRUNCATE" => {
                // 允许标量函数调用 REPLACE(...) / TRUNCATE(...)，拦截写操作语句。
                if !matches!(next, Some(SqlToken::LParen)) {
                    return Err(Error::Invalid(format!(
                        "安全限制：只读查询中禁止使用 {word} 语句"
                    )));
                }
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
                    return Err(Error::Invalid(
                        "安全限制：不支持执行带行锁子句（FOR UPDATE / FOR SHARE）的查询".into(),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 扫描 SQL 词法单元；按 SQL 标准解析字符串与注释，拒绝未闭合字面量与可执行条件注释。
fn tokenize_sql(sql: &str) -> Result<Vec<SqlToken>, Error> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let ch = sql[i..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if sql[i..].starts_with("--") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if sql[i..].starts_with("/*") {
            if sql[i + 2..].starts_with('!') {
                return Err(Error::Invalid(
                    "安全限制：不支持包含可执行条件注释 /*! ... */ 的 SQL".into(),
                ));
            }
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if sql[i..].starts_with("/*") {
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
                return Err(Error::Invalid("SQL 块注释未闭合".into()));
            }
            continue;
        }
        if ch == '\'' {
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += sql[i..].chars().next().map_or(1, char::len_utf8);
            }
            if !closed {
                return Err(Error::Invalid("SQL 字符串字面量未闭合".into()));
            }
            tokens.push(SqlToken::StringLiteral);
            continue;
        }
        if ch == '"' || ch == '`' {
            let quote = ch as u8;
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == quote {
                    if bytes.get(i + 1) == Some(&quote) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += sql[i..].chars().next().map_or(1, char::len_utf8);
            }
            if !closed {
                return Err(Error::Invalid("SQL 引号标识符未闭合".into()));
            }
            tokens.push(SqlToken::QuotedIdent);
            continue;
        }
        if ch == '[' {
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b']' {
                    if bytes.get(i + 1) == Some(&b']') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += sql[i..].chars().next().map_or(1, char::len_utf8);
            }
            if !closed {
                return Err(Error::Invalid("SQL 方括号标识符未闭合".into()));
            }
            tokens.push(SqlToken::QuotedIdent);
            continue;
        }
        if ch == '$'
            && let Some(tag_len) = dollar_quote_tag_len(&sql[i..])
        {
            let tag = &sql[i..i + tag_len];
            let content_start = i + tag_len;
            let Some(rel_end) = sql[content_start..].find(tag) else {
                return Err(Error::Invalid("SQL 美元引号字符串未闭合".into()));
            };
            i = content_start + rel_end + tag_len;
            tokens.push(SqlToken::StringLiteral);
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
            _ if ch.is_ascii_alphabetic() || ch == '_' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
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

/// 识别 PostgreSQL dollar-quoted 字符串起始标记（`$$` 或 `$tag$`）。
fn dollar_quote_tag_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    if bytes.get(1) == Some(&b'$') {
        return Some(2);
    }
    let second = *bytes.get(1)?;
    if !(second.is_ascii_alphabetic() || second == b'_') {
        return None;
    }
    let mut idx = 2;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b == b'$' {
            return Some(idx + 1);
        }
        if !(b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        idx += 1;
    }
    None
}

/// 将网页表单字段转换为 MyBatis 求值上下文，并支持点号嵌套参数与 JSON 数组。
fn form_parameters(params: &[SqlParamSpec], fields: &Value) -> Result<Value, Error> {
    if params.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let fields = fields
        .as_object()
        .ok_or_else(|| Error::Invalid("SQL 参数表单格式错误".into()))?;
    let mut root = Map::new();
    for spec in params {
        let name = &spec.name;
        let field = fields
            .get(name)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Invalid(format!("缺少参数：{name}")))?;
        let kind = field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(spec.default_type.as_str());
        let raw = field.get("value").and_then(Value::as_str).unwrap_or("");
        let value = match kind {
            "number" => {
                let parsed: Value = serde_json::from_str(raw)
                    .map_err(|_| Error::Invalid(format!("参数 {name} 必须是数字")))?;
                if !parsed.is_number() {
                    return Err(Error::Invalid(format!("参数 {name} 必须是数字")));
                }
                parsed
            }
            "boolean" => match raw {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => return Err(Error::Invalid(format!("参数 {name} 必须是 true 或 false"))),
            },
            "array" => {
                let parsed: Value = serde_json::from_str(raw).map_err(|_| {
                    Error::Invalid(format!("参数 {name} 必须是合法的 JSON 数组，例如 [1, 2]"))
                })?;
                if !parsed.is_array() {
                    return Err(Error::Invalid(format!(
                        "参数 {name} 必须是 JSON 数组，例如 [1, 2]"
                    )));
                }
                parsed
            }
            "null" => Value::Null,
            _ => Value::String(raw.to_owned()),
        };
        insert_parameter(&mut root, name, value)?;
    }
    Ok(Value::Object(root))
}

/// 把点号参数写入嵌套对象，匹配 MyBatis 的 user.name 取值方式。
fn insert_parameter(root: &mut Map<String, Value>, name: &str, value: Value) -> Result<(), Error> {
    let mut parts = name.split('.').peekable();
    let Some(first) = parts.next() else {
        return Err(Error::Invalid("参数名为空".into()));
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
        current = entry
            .as_object_mut()
            .ok_or_else(|| Error::Invalid(format!("参数路径冲突：{name}")))?;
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
    params
        .into_iter()
        .map(|(name, default_type)| SqlParamSpec { name, default_type })
        .collect()
}

fn record_param(
    params: &mut BTreeMap<String, SqlParamType>,
    locals: &BTreeSet<String>,
    name: &str,
    kind: SqlParamType,
) {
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

fn collect_node_params(
    source: &str,
    mapper: &MapperXml,
    node: &XmlNode,
    locals: &BTreeSet<String>,
    depth: usize,
    params: &mut BTreeMap<String, SqlParamType>,
) {
    if depth > 16 {
        return;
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
            collect_node_params(source, mapper, fragment, &child_locals, depth + 1, params);
        }
        return;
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
        return;
    }
    let Some((open_end, close_start)) = node_inner_bounds(source, node) else {
        return;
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
        collect_node_params(source, mapper, child, &child_locals, depth, params);
        cursor = child.end;
    }
    let tail = strip_xml_comments(&source[cursor..close_start]);
    for reference in param_refs(&tail) {
        record_param(params, &child_locals, &reference.expr, SqlParamType::String);
    }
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
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let source_id = match connect_config(&project, config) {
        Ok(source_id) => source_id,
        Err(error) => {
            host::notify(
                NotificationLevel::Error,
                "MyBatis SQL 连接失败",
                &error.to_string(),
            );
            return Err(error);
        }
    };
    let result = match project.database_execute_query(&source_id, sql, Some(100)) {
        Ok(result) => result,
        Err(error) => {
            host::notify(
                NotificationLevel::Error,
                "MyBatis SQL 执行失败",
                &error.to_string(),
            );
            return Err(error);
        }
    };
    host::notify(
        NotificationLevel::Info,
        "MyBatis SQL 已执行",
        &format!(
            "返回 {} 行，耗时 {} ms",
            result.rows.len(),
            result.elapsed_ms
        ),
    );
    Ok(SqlExecution {
        message: format!(
            "已执行 {}，耗时 {} ms",
            statement.attr_value("id").unwrap_or("SQL"),
            result.elapsed_ms
        ),
        payload: json!({
            "op": "init",
            "statementId": statement.attr_value("id").unwrap_or("SQL"),
            "config": config.path,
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
        return mapper
            .statement(id)
            .ok_or_else(|| Error::Invalid(format!("找不到 SQL 语句：{id}")));
    }
    let caret = selections
        .first()
        .and_then(|selection| crate::text::byte_at(source, selection.start))
        .ok_or_else(|| Error::Invalid("无法定位光标".into()))?;
    mapper
        .statements
        .iter()
        .find(|statement| statement.start <= caret && caret < statement.end)
        .ok_or_else(|| Error::Invalid("请将光标放在 SQL 语句内".into()))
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
        return Err(Error::Invalid(
            "没有找到可用的 application/bootstrap 配置文件（prod 配置不会被读取）".into(),
        ));
    }
    Ok(())
}

/// 发现并解析非 prod 的 Spring/MyBatis 常见配置文件。
/// 扫描常见 Spring 配置文件并过滤生产环境文件。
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
    let mut configs = Vec::new();
    for path in paths {
        if is_prod_path(&path) {
            continue;
        }
        let text = project.read_file(&path)?;
        if let Some(config) = parse_config(&path, &text) {
            configs.push(config);
        }
    }
    configs.sort_by_key(|config| {
        (
            !config.path.to_ascii_lowercase().contains("dev"),
            config.path.clone(),
        )
    });
    disambiguate_source_names(&mut configs);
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
            config.source.name = module_qualified_name(&config.path);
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
            config.source.name = config.path.clone();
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
    }
    normalized
}

/// 判断路径是否带有生产环境标记，生产配置禁止读取。
fn is_prod_path(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| part.to_ascii_lowercase().contains("prod"))
}

/// 解析 properties、YAML 和 TOML 的 datasource 常用字段，凭据只写入安全存储。
/// 把一个配置文件转换为宿主可连接的数据源定义。
fn parse_config(path: &str, text: &str) -> Option<SqlConfig> {
    let values = match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "properties" => parse_properties(text),
        "toml" => parse_toml(text),
        _ => parse_yaml(text),
    };
    let (url_key, url) = find_datasource_url(&values)?;
    let endpoint = parse_jdbc_url(&url)?;
    let prefix = url_key
        .strip_suffix(".jdbc-url")
        .or_else(|| url_key.strip_suffix(".url"))
        .unwrap_or("");
    let username = value_with_prefix(
        &values,
        prefix,
        &["username", "user"],
        &[
            "spring.datasource.username",
            "spring.datasource.user",
            "datasource.username",
            "datasource.user",
            "db.username",
            "db.user",
        ],
    );
    let password = value_with_prefix(
        &values,
        prefix,
        &["password"],
        &[
            "spring.datasource.password",
            "datasource.password",
            "db.password",
        ],
    );
    let source = PluginDataSource {
        id: source_id(path),
        name: config_file_name(path).to_owned(),
        driver: endpoint.driver,
        host: endpoint.host,
        port: endpoint.port,
        database: endpoint.database,
        user: username,
        // URL 可能包含用户误写的凭据，拆分后只使用非敏感连接字段。
        url: None,
        options: Vec::new(),
    };
    Some(SqlConfig {
        path: path.to_owned(),
        source,
        password: password.filter(|value| !value.contains("${")),
    })
}

/// 先匹配标准 datasource URL，再回退到动态数据源的任意 `.url` 键。
fn find_datasource_url(values: &BTreeMap<String, String>) -> Option<(String, String)> {
    let known = [
        "spring.datasource.url",
        "spring.datasource.jdbc-url",
        "spring.datasource.hikari.jdbc-url",
        "spring.datasource.druid.url",
        "datasource.url",
        "db.url",
    ];
    for key in known {
        if let Some(value) = values.get(key) {
            let value = expand_default(value);
            if !value.is_empty() {
                return Some((key.to_owned(), value));
            }
        }
    }
    values.iter().find_map(|(key, value)| {
        let is_url = key.ends_with(".url") || key.ends_with(".jdbc-url");
        if !is_url || !key.contains("datasource") {
            return None;
        }
        let value = expand_default(value);
        (!value.is_empty()).then(|| (key.clone(), value))
    })
}

/// 按动态数据源 URL 的同级前缀读取用户名或密码，找不到时回退标准键。
fn value_with_prefix(
    values: &BTreeMap<String, String>,
    prefix: &str,
    suffixes: &[&str],
    fallback: &[&str],
) -> Option<String> {
    if !prefix.is_empty() {
        for suffix in suffixes {
            let key = format!("{prefix}.{suffix}");
            if let Some(value) = values.get(&key) {
                let value = expand_default(value);
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    first_value(values, fallback)
}

/// 按优先级读取第一个非空配置值。
fn first_value(values: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| values.get(*key))
        .map(|value| expand_default(value))
        .filter(|value| !value.is_empty())
}

/// 展开带默认值的环境变量表达式，避免把占位符当作凭据。
fn expand_default(value: &str) -> String {
    let value = unquote(value.trim());
    value
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
        .and_then(|value| value.split_once(':').map(|(_, default)| default))
        .unwrap_or(value)
        .to_owned()
}

struct JdbcEndpoint {
    driver: String,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
}

/// 从 JDBC URL 提取驱动、主机、端口和数据库名（支持常见关系型数据库、Oracle Thin/SID 与 SQLite）。
fn parse_jdbc_url(url: &str) -> Option<JdbcEndpoint> {
    let trimmed = url.trim();
    let raw = strip_prefix_ignore_ascii_case(trimmed, "jdbc:").unwrap_or(trimmed);
    let (scheme, rest) = raw.split_once(':')?;
    match scheme.to_ascii_lowercase().as_str() {
        "sqlite" | "sqlite3" => parse_sqlite_url(rest),
        "oracle" | "oracledb" => parse_oracle_url(rest),
        "mysql" | "mariadb" => parse_authority_jdbc_url("mysql", rest),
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
    let path = without_file.split('?').next().unwrap_or("").trim();
    if path.is_empty() {
        return None;
    }
    Some(JdbcEndpoint {
        driver: "sqlite".to_owned(),
        host: None,
        port: None,
        database: Some(path.to_owned()),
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
    if target.starts_with('(') {
        return parse_oracle_tns(target);
    }
    let main = target.split(['?', ';']).next().unwrap_or(target);
    if let Some((host_port, service)) = main.split_once('/') {
        let (host, port) = split_host_port(host_port)?;
        let database = (!service.is_empty()).then(|| service.to_owned());
        return Some(JdbcEndpoint {
            driver: "oracle".to_owned(),
            host: Some(host),
            port,
            database,
        });
    }
    let (host, port, sid) = split_oracle_sid_endpoint(main)?;
    Some(JdbcEndpoint {
        driver: "oracle".to_owned(),
        host: Some(host),
        port,
        database: sid,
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
    let (host, port) = split_host_port(host_port)?;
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
    Some(JdbcEndpoint {
        driver: driver.to_owned(),
        host: Some(host),
        port,
        database,
    })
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
        if let Ok(port) = port_str.parse::<u16>() {
            return Some((host.to_owned(), Some(port)));
        }
    }
    Some((endpoint.to_owned(), None))
}

/// 解析 Java properties 的键值。
fn parse_properties(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((key, value)) = line.split_once(['=', ':']) else {
            continue;
        };
        out.insert(
            key.trim().to_ascii_lowercase(),
            unquote(value.trim()).to_owned(),
        );
    }
    out
}

/// 解析简单 TOML 节和键值。
fn parse_toml(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let full = if section.is_empty() {
            key
        } else {
            format!("{section}.{key}")
        };
        out.insert(full, unquote(value.trim()).to_owned());
    }
    out
}

/// 解析常见缩进式 YAML 键值，覆盖 Spring datasource 结构。
fn parse_yaml(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let raw = line.trim_end();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        while stack.last().is_some_and(|(level, _)| *level >= indent) {
            stack.pop();
        }
        if value.trim().is_empty() {
            stack.push((indent, key));
            continue;
        }
        let mut full = stack
            .iter()
            .map(|(_, key)| key.as_str())
            .collect::<Vec<_>>()
            .join(".");
        if !full.is_empty() {
            full.push('.');
        }
        full.push_str(&key);
        out.insert(
            full,
            unquote(value.split('#').next().unwrap_or(value).trim()).to_owned(),
        );
    }
    out
}

/// 去除配置值外层引号。
fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
        })
        .unwrap_or(value)
}

/// 从配置路径提取文件名，兼容正反斜杠分隔符。
fn config_file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// 根据配置路径生成稳定且不含敏感信息的数据源 id。
fn source_id(path: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("mybatisx-sql-{hash:016x}")
}

const DATA_SOURCES_PATH: &str = ".openidea/data-sources.toml";

/// 将配置写入宿主安全数据源并连接，密码不会进入日志或普通配置字段。
fn connect_config(project: &openidea_plugin::Project, config: &SqlConfig) -> Result<String, Error> {
    let mut last_error = None;
    for attempt in 0..2 {
        // 每次运行都同步插件数据源，用户从数据库工具窗口删除或停用后可以自动恢复。
        upsert_config_source(project, config)?;
        if let Some(password) = config.password.as_deref() {
            project.set_data_source_credential(&config.source.id, password)?;
        }
        if let Err(error) = project.connect_data_source(&config.source.id) {
            last_error = Some(error);
            continue;
        }
        // 插件私有 id 和数据库查询使用的宿主 id 不同，连接完成后必须从当前窗口解析宿主 id。
        match resolve_connected_source(project, config) {
            Ok(source_id) => return Ok(source_id),
            Err(error) => last_error = Some(error),
        }
        if attempt == 0 {
            // 某些宿主版本在刚重建数据源后首次连接只刷新数据库树，再连接一次即可完成握手。
            continue;
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Invalid("数据库连接失败".into())))
}

/// 同步插件数据源；若宿主在删除最后一个数据源后残留 `data-source = []`，清理空数组后重试。
fn upsert_config_source(
    project: &openidea_plugin::Project,
    config: &SqlConfig,
) -> Result<(), Error> {
    match project.upsert_data_source(&config.source) {
        Ok(()) => Ok(()),
        Err(error) if is_empty_sources_table_error(&error) => {
            repair_empty_data_sources_file(project, error)?;
            project.upsert_data_source(&config.source)
        }
        Err(error) => Err(error),
    }
}

/// 判断错误是否为 OpenIDEA 拒绝 `data-source = []` 空数组格式的校验失败。
fn is_empty_sources_table_error(error: &Error) -> bool {
    error
        .to_string()
        .contains("plugin sources require [[data-source]] tables")
}

/// 仅在 `.openidea/data-sources.toml` 确认为空数组时清理该条目，不改动已有数据源定义。
fn repair_empty_data_sources_file(
    project: &openidea_plugin::Project,
    original: Error,
) -> Result<(), Error> {
    let Ok(content) = project.read_file(DATA_SOURCES_PATH) else {
        return Err(original);
    };
    let Some(cleaned) = strip_empty_data_sources_array(&content) else {
        return Err(original);
    };
    project
        .write_file(DATA_SOURCES_PATH, &cleaned)
        .map_err(|write_error| {
            Error::Invalid(format!(
                "检测到 {DATA_SOURCES_PATH} 残留空数组 data-source = []，自动清理失败（{write_error}）；请授权项目写入或手动清空该文件后重试"
            ))
        })
}

/// 若文件除去空白和注释外仅包含 `data-source = []`，返回移除该空数组后的文本。
fn strip_empty_data_sources_array(text: &str) -> Option<String> {
    let mut code = String::new();
    let mut comments = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            comments.push(line);
            continue;
        }
        let without_comment = trimmed.split('#').next().unwrap_or("");
        for ch in without_comment.chars() {
            if !ch.is_whitespace() {
                code.push(ch);
            }
        }
    }
    if code != "data-source=[]" {
        return None;
    }
    if comments.is_empty() {
        Some(String::new())
    } else {
        let mut out = comments.join("\n");
        out.push('\n');
        Some(out)
    }
}

/// 从当前窗口的已连接数据源中解析宿主分配的查询 ID。
fn resolve_connected_source(
    project: &openidea_plugin::Project,
    config: &SqlConfig,
) -> Result<String, Error> {
    let connected = project.connected_data_sources()?;
    match_connected_source(&connected, config).ok_or_else(|| {
        Error::Invalid(format!(
            "数据源已重建，但当前窗口没有找到：{}，请确认连接已完成",
            config.source.name
        ))
    })
}

/// 仅按插件数据源 ID 或数据源名称匹配已连接数据源，避免回退命中用户的其他数据库连接。
fn match_connected_source(connected: &[ConnectedDataSource], config: &SqlConfig) -> Option<String> {
    if let Some(source) = connected
        .iter()
        .find(|source| source.source_id == config.source.id)
    {
        return Some(source.source_id.clone());
    }
    let exact: Vec<_> = connected
        .iter()
        .filter(|source| {
            source.name == config.source.name
                && source.driver.eq_ignore_ascii_case(&config.source.driver)
                && source.database == config.source.database
        })
        .collect();
    if exact.len() == 1 {
        return Some(exact[0].source_id.clone());
    }
    let by_name_and_driver: Vec<_> = connected
        .iter()
        .filter(|source| {
            source.name == config.source.name
                && source.driver.eq_ignore_ascii_case(&config.source.driver)
        })
        .collect();
    if by_name_and_driver.len() == 1 {
        return Some(by_name_and_driver[0].source_id.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use openidea_plugin::{ConnectedDataSource, Error};
    use serde_json::{Value, json};

    use super::{
        SqlParamSpec, SqlParamType, collect_statement_params, collect_test_names_with_locals,
        config_file_name, disambiguate_source_names, ensure_readonly_query, ensure_safe_statement,
        form_parameters, is_empty_sources_table_error, match_connected_source, parse_config,
        parse_jdbc_url, parse_properties, parse_yaml, statement_sql_preview,
        strip_empty_data_sources_array,
    };
    use crate::sql_preview::render_with_mapper;
    use crate::xml::parse_mapper;

    #[test]
    fn parses_spring_properties() {
        let values = parse_properties(
            "spring.datasource.url=jdbc:mysql://127.0.0.1:3306/app\nspring.datasource.username=dev",
        );
        assert_eq!(values["spring.datasource.username"], "dev");
    }

    #[test]
    fn parses_nested_yaml() {
        let values =
            parse_yaml("spring:\n  datasource:\n    url: jdbc:postgresql://localhost:5432/app");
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
            "spring:\n  datasource:\n    url: jdbc:oracle:thin:@//ora.dev:1521/orclpdb\n    username: app\n",
        )
        .unwrap();
        assert_eq!(oracle.source.driver, "oracle");
        assert_eq!(oracle.source.host.as_deref(), Some("ora.dev"));
        assert_eq!(oracle.source.port, Some(1521));
        assert_eq!(oracle.source.database.as_deref(), Some("orclpdb"));
        assert_eq!(oracle.source.user.as_deref(), Some("app"));

        let sqlite = parse_config(
            "src/main/resources/application-local.properties",
            "spring.datasource.url=jdbc:sqlite:/tmp/local.db\n",
        )
        .unwrap();
        assert_eq!(sqlite.source.driver, "sqlite");
        assert_eq!(sqlite.source.host, None);
        assert_eq!(sqlite.source.port, None);
        assert_eq!(sqlite.source.database.as_deref(), Some("/tmp/local.db"));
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
            "SELECT u.id, u.delete, \"update\" FROM users u WHERE u.note = $$DELETE FROM users$$",
        ] {
            assert!(
                ensure_readonly_query(sql).is_ok(),
                "unexpected error for: {sql}"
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
            "/*!50000 DELETE FROM users */",
            "SELECT 1 /*!50000 ; DELETE FROM users */",
            "SELECT 'abc\\'; DELETE FROM users -- '",
            "SELECT 'unterminated",
            "/* unterminated SELECT 1",
        ] {
            assert!(
                ensure_readonly_query(sql).is_err(),
                "expected rejection for: {sql}"
            );
        }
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
        assert!(ensure_readonly_query(&sql).is_ok());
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
    fn strips_empty_data_sources_array_and_keeps_comments() {
        assert_eq!(
            strip_empty_data_sources_array("data-source = []\n").as_deref(),
            Some("")
        );
        assert_eq!(
            strip_empty_data_sources_array("# keep\ndata-source = [\n]\n").as_deref(),
            Some("# keep\n")
        );
    }

    #[test]
    fn keeps_non_empty_data_sources_toml_untouched() {
        assert!(strip_empty_data_sources_array("").is_none());
        assert!(strip_empty_data_sources_array("[[data-source]]\nid = \"a\"\n").is_none());
        assert!(strip_empty_data_sources_array("data-source = [{ id = \"a\" }]\n").is_none());
        assert!(strip_empty_data_sources_array("other = 1\ndata-source = []\n").is_none());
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
        assert_eq!(configs[0].source.name, "module-a/application-dev.yml");
        assert_eq!(configs[1].source.name, "module-b/application-dev.yml");
        assert_eq!(configs[2].source.name, "application-local.yml");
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
        assert_eq!(match_connected_source(&[unrelated_prod], &config), None);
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
            name: "application-dev.yml".into(),
            driver: "sqlserver".into(),
            database: Some("app".into()),
        };
        assert_eq!(
            match_connected_source(&[connected], &config).as_deref(),
            Some("host-id-1")
        );
    }
}
