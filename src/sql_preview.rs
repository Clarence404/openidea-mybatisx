//! MyBatis 动态 SQL 预览：在本地求值常见标签，不连接数据库。
use std::collections::BTreeMap;

use openidea_plugin::{Error, Invocation, host};
use serde_json::Value;

use crate::text::byte_at;
use crate::xml::{MapperXml, XmlNode, parse_mapper};

pub fn preview_at_caret(ctx: &Invocation, arg: Option<&str>) -> Result<String, Error> {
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
    let params = match arg {
        Some(json) => serde_json::from_str(json).map_err(|_| {
            Error::Invalid(tr!(
                "参数必须是 JSON 对象",
                "The parameters must be a JSON object"
            ))
        })?,
        None => Value::Null,
    };
    let sql = if params.is_null() {
        sketch(&doc.text, &mapper, statement)?
    } else {
        render_with_mapper(&doc.text, &mapper, statement, &params)?
    };
    // 预览是主功能，复制只是附带便利；剪贴板未授权时仍应展示结果，
    // 因此降级为多行对话框，避免整个命令因权限失败。
    if host::copy_to_clipboard(&sql).is_ok() {
        return Ok(sql);
    }
    host::input_multiline(
        &tr!(
            "MyBatisX SQL 预览（未授权剪贴板，可手动复制）",
            "MyBatisX SQL preview (the clipboard is not allowed, copy it by hand)"
        ),
        Some(&sql),
    )?;
    Ok(tr!(
        "已打开 SQL 预览；剪贴板未授权，未自动复制",
        "SQL preview opened. It was not copied because the clipboard is not allowed"
    ))
}

/// 没有参数时的预览：所有条件都算成立，`#{…}` 原样保留。
pub fn sketch(source: &str, mapper: &MapperXml, statement: &XmlNode) -> Result<String, Error> {
    let ctx = RenderContext {
        source,
        mapper,
        params: &Value::Null,
        dialect: SqlDialect::Standard,
        sketch: true,
    };
    let sql = ctx.render(statement, &BTreeMap::new(), 0)?;
    // 去掉标签后会留下空行。
    let lines: Vec<_> = sql.lines().filter(|l| !l.trim().is_empty()).collect();
    Ok(lines.join("\n").trim().to_owned())
}

pub fn render_with_mapper(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
    params: &Value,
) -> Result<String, Error> {
    render_with_mapper_for_dialect(source, mapper, statement, params, SqlDialect::Standard)
}

/// 按目标数据库方言渲染参数，避免不同方言的反斜杠与引号规则造成 SQL 注入。
pub fn render_with_mapper_for_dialect(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
    params: &Value,
    dialect: SqlDialect,
) -> Result<String, Error> {
    if !params.is_object() {
        return Err(Error::Invalid(tr!(
            "参数必须是 JSON 对象",
            "The parameters must be a JSON object"
        )));
    }
    let ctx = RenderContext {
        source,
        mapper,
        params,
        dialect,
        sketch: false,
    };
    let sql = ctx.render(statement, &BTreeMap::new(), 0)?;
    let sql = sql.trim();
    if sql.is_empty() {
        return Err(Error::Invalid(tr!(
            "语句求值结果为空",
            "The statement renders to nothing"
        )));
    }
    Ok(sql.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlDialect {
    Standard,
    MySql,
    Postgres,
    SqlServer,
    Oracle,
    ClickHouse,
    Sqlite,
}

impl SqlDialect {
    pub fn from_driver(driver: &str) -> Self {
        match driver.to_ascii_lowercase().as_str() {
            "mysql" | "mariadb" => Self::MySql,
            "postgres" | "postgresql" => Self::Postgres,
            "sqlserver" | "mssql" => Self::SqlServer,
            "oracle" => Self::Oracle,
            "clickhouse" => Self::ClickHouse,
            "sqlite" | "sqlite3" => Self::Sqlite,
            _ => Self::Standard,
        }
    }
}

struct RenderContext<'a> {
    source: &'a str,
    mapper: &'a MapperXml,
    params: &'a Value,
    dialect: SqlDialect,
    sketch: bool,
}

impl RenderContext<'_> {
    fn render(
        &self,
        node: &XmlNode,
        locals: &BTreeMap<String, Value>,
        depth: usize,
    ) -> Result<String, Error> {
        if depth > 16 {
            return Err(Error::Invalid(tr!(
                "include 嵌套超过 16 层",
                "More than 16 nested includes"
            )));
        }
        match node.tag.as_str() {
            "select" | "insert" | "update" | "delete" | "sql" => {
                self.render_children(node, locals, depth)
            }
            "if" => {
                if self.test(node.attr_value("test").unwrap_or(""), locals)? {
                    self.render_children(node, locals, depth)
                } else {
                    Ok(String::new())
                }
            }
            "choose" => {
                for child in &node.children {
                    match child.tag.as_str() {
                        "when" => {
                            if self.test(child.attr_value("test").unwrap_or(""), locals)? {
                                return self.render_children(child, locals, depth);
                            }
                        }
                        "otherwise" => return self.render_children(child, locals, depth),
                        _ => {}
                    }
                }
                Ok(String::new())
            }
            "where" => {
                let body = self.render_children(node, locals, depth)?;
                Ok(wrap_where(body))
            }
            "set" => {
                let body = self.render_children(node, locals, depth)?;
                Ok(wrap_set(body))
            }
            "trim" => {
                let body = self.render_children(node, locals, depth)?;
                Ok(apply_trim(node, body))
            }
            "foreach" => self.render_foreach(node, locals, depth),
            "include" => self.render_include(node, locals, depth),
            "bind" => Ok(String::new()),
            "property" | "when" | "otherwise" => self.render_children(node, locals, depth),
            other => Err(Error::Invalid(tr!(
                "暂不支持动态标签 <{other}>",
                "The tag <{other}> is not supported yet"
            ))),
        }
    }

    fn render_children(
        &self,
        node: &XmlNode,
        locals: &BTreeMap<String, Value>,
        depth: usize,
    ) -> Result<String, Error> {
        if node.self_closing {
            return Ok(String::new());
        }
        let Some(open_end) = opening_tag_end(self.source, node.start) else {
            return Err(Error::Invalid(tr!(
                "<{}> 开始标签不完整",
                "The opening tag <{}> is incomplete",
                node.tag
            )));
        };
        let Some(close_start) = self.source[open_end..node.end]
            .rfind("</")
            .map(|offset| open_end + offset)
        else {
            return Err(Error::Invalid(tr!(
                "<{}> 结束标签不完整",
                "The closing tag of <{}> is incomplete",
                node.tag
            )));
        };
        let mut out = String::new();
        let mut cursor = open_end;
        for child in &node.children {
            if child.start < cursor || child.end > close_start {
                continue;
            }
            out.push_str(&self.render_text(&self.source[cursor..child.start], locals)?);
            out.push_str(&self.render(child, locals, depth)?);
            cursor = child.end;
        }
        out.push_str(&self.render_text(&self.source[cursor..close_start], locals)?);
        Ok(out)
    }

    fn render_foreach(
        &self,
        node: &XmlNode,
        locals: &BTreeMap<String, Value>,
        depth: usize,
    ) -> Result<String, Error> {
        if self.sketch {
            let body = self.render_children(node, locals, depth)?;
            let part = |name| node.attr_value(name).unwrap_or("");
            return Ok(format!("{}{}{}", part("open"), body.trim(), part("close")));
        }
        let collection = node.attr_value("collection").unwrap_or("");
        let value = self.resolve(collection, locals).ok_or_else(|| {
            Error::Invalid(tr!(
                "foreach 集合不存在：{collection}",
                "The foreach collection is missing: {collection}"
            ))
        })?;
        let items = value.as_array().ok_or_else(|| {
            Error::Invalid(tr!(
                "foreach 集合不是数组：{collection}",
                "The foreach collection is not an array: {collection}"
            ))
        })?;
        let item_name = node.attr_value("item").unwrap_or("item");
        let index_name = node.attr_value("index").unwrap_or("index");
        let separator = node.attr_value("separator").unwrap_or("");
        let open = node.attr_value("open").unwrap_or("");
        let close = node.attr_value("close").unwrap_or("");
        let mut parts = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let mut scope = locals.clone();
            scope.insert(item_name.to_owned(), item.clone());
            scope.insert(index_name.to_owned(), Value::from(index));
            parts.push(self.render_children(node, &scope, depth)?);
        }
        Ok(format!("{open}{}{close}", parts.join(separator)))
    }

    fn render_include(
        &self,
        node: &XmlNode,
        locals: &BTreeMap<String, Value>,
        depth: usize,
    ) -> Result<String, Error> {
        let refid = node
            .attr_value("refid")
            .ok_or_else(|| Error::Invalid(tr!("<include> 缺少 refid", "<include> has no refid")))?;
        let fragment = self
            .mapper
            .fragments
            .iter()
            .find(|fragment| fragment.attr_value("id") == Some(refid))
            .ok_or_else(|| {
                Error::Invalid(tr!(
                    "找不到 <sql id=\"{refid}\">",
                    "<sql id=\"{refid}\"> was not found"
                ))
            })?;
        let mut scope = locals.clone();
        for child in &node.children {
            if child.tag != "property" {
                continue;
            }
            let Some(name) = child.attr_value("name") else {
                continue;
            };
            let value = child.attr_value("value").unwrap_or("");
            scope.insert(
                name.to_owned(),
                Value::String(self.render_text(value, locals)?),
            );
        }
        self.render(fragment, &scope, depth + 1)
    }

    fn render_text(&self, text: &str, locals: &BTreeMap<String, Value>) -> Result<String, Error> {
        let text = strip_xml_blocks(text)?;
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(start) = next_placeholder(rest) {
            out.push_str(&decode_entities(&rest[..start])?);
            let (kind, expr, end) = parse_placeholder(&rest[start..])?;
            if self.sketch && self.resolve(expr, locals).is_none() {
                out.push_str(&rest[start..start + end]);
                rest = &rest[start + end..];
                continue;
            }
            let value = self.resolve(expr, locals).ok_or_else(|| {
                Error::Invalid(tr!("缺少参数：{expr}", "Missing parameter: {expr}"))
            })?;
            if kind == '#' {
                out.push_str(&literal_for_dialect(&value, self.dialect)?);
            } else {
                out.push_str(&raw_value(&value)?);
            }
            rest = &rest[start + end..];
        }
        out.push_str(&decode_entities(rest)?);
        Ok(out)
    }

    fn test(&self, test: &str, locals: &BTreeMap<String, Value>) -> Result<bool, Error> {
        if self.sketch || test.trim().is_empty() {
            return Ok(true);
        }
        let mut parser = ExprParser::new(test, self.params, locals)?;
        let value = parser.parse_expression()?;
        if !parser.at_end() {
            return Err(Error::Invalid(tr!(
                "无法解析 test 表达式：{test}",
                "The test expression could not be parsed: {test}"
            )));
        }
        Ok(truthy(&value))
    }

    fn resolve(&self, expr: &str, locals: &BTreeMap<String, Value>) -> Option<Value> {
        resolve_path(expr, locals, self.params)
    }
}

fn next_placeholder(text: &str) -> Option<usize> {
    [text.find("#{"), text.find("${")]
        .into_iter()
        .flatten()
        .min()
}

fn parse_placeholder(text: &str) -> Result<(char, &str, usize), Error> {
    let kind = text.chars().next().unwrap_or('#');
    if !matches!(kind, '#' | '$') || !text[kind.len_utf8()..].starts_with('{') {
        return Err(Error::Invalid(tr!(
            "无法识别参数占位符",
            "Unknown parameter placeholder"
        )));
    }
    let content = &text[kind.len_utf8() + 1..];
    let close = content.find('}').ok_or_else(|| {
        Error::Invalid(tr!(
            "参数占位符未闭合",
            "The parameter placeholder is not closed"
        ))
    })?;
    let expr = content[..close].split(',').next().unwrap_or("").trim();
    if expr.is_empty() {
        return Err(Error::Invalid(tr!(
            "参数占位符为空",
            "The parameter placeholder is empty"
        )));
    }
    Ok((kind, expr, kind.len_utf8() + close + 2))
}

fn resolve_path(expr: &str, locals: &BTreeMap<String, Value>, params: &Value) -> Option<Value> {
    if expr.trim().is_empty() {
        return None;
    }
    let mut parts = expr.split('.');
    let head = parts.next()?;
    let mut current = locals
        .get(head)
        .cloned()
        .or_else(|| params.get(head).cloned())?;
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if part == "size()" || part == "length()" {
            current = Value::from(match &current {
                Value::Array(items) => items.len(),
                Value::Object(map) => map.len(),
                Value::String(text) => text.chars().count(),
                _ => return None,
            });
            continue;
        }
        if part == "isEmpty()" {
            current = Value::Bool(!truthy(&current));
            continue;
        }
        current = match current {
            Value::Object(map) => map.get(part)?.clone(),
            Value::Array(items) => items.get(part.parse::<usize>().ok()?)?.clone(),
            _ => return None,
        };
    }
    Some(current)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn literal_for_dialect(value: &Value, dialect: SqlDialect) -> Result<String, Error> {
    match value {
        Value::Null => Ok("NULL".into()),
        Value::Bool(value) => {
            // SQL Server 与旧版 Oracle 没有布尔字面量，用 1/0 保持可执行。
            let literal = match dialect {
                SqlDialect::SqlServer | SqlDialect::Oracle => {
                    if *value {
                        "1"
                    } else {
                        "0"
                    }
                }
                _ => {
                    if *value {
                        "TRUE"
                    } else {
                        "FALSE"
                    }
                }
            };
            Ok(literal.into())
        }
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => {
            if value.contains('\0') {
                return Err(Error::Invalid(tr!(
                    "参数值不能包含 NUL 字符",
                    "A parameter value cannot contain NUL"
                )));
            }
            Ok(quote_string(value, dialect))
        }
        _ => Err(Error::Invalid(tr!(
            "参数仅支持标量值",
            "A parameter must be a single value"
        ))),
    }
}

fn quote_string(value: &str, dialect: SqlDialect) -> String {
    match dialect {
        // MySQL/MariaDB 默认把反斜杠当转义符；同时转义反斜杠和单引号，
        // 使 NO_BACKSLASH_ESCAPES 模式下也不会改变引号边界。
        SqlDialect::MySql | SqlDialect::ClickHouse => {
            let escaped = value.replace('\\', "\\\\").replace('\'', "''");
            format!("'{escaped}'")
        }
        // E'' 显式启用反斜杠转义，不受 standard_conforming_strings 设置影响；
        // 没有反斜杠时两种写法等价，用普通引号更好读。
        SqlDialect::Postgres if value.contains('\\') => {
            let escaped = value.replace('\\', "\\\\").replace('\'', "''");
            format!("E'{escaped}'")
        }
        // N'' 保留 SQL Server 的 Unicode 字符。
        SqlDialect::SqlServer => format!("N'{}'", value.replace('\'', "''")),
        SqlDialect::Postgres | SqlDialect::Oracle | SqlDialect::Sqlite | SqlDialect::Standard => {
            format!("'{}'", value.replace('\'', "''"))
        }
    }
}

fn raw_value(value: &Value) -> Result<String, Error> {
    match value {
        Value::Null => Ok("NULL".into()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => Ok(value.clone()),
        _ => Err(Error::Invalid(tr!(
            "${{}} 仅支持标量值",
            "${{}} must be a single value"
        ))),
    }
}

fn wrap_where(body: String) -> String {
    let mut body = body.trim().to_owned();
    for keyword in ["AND ", "OR "] {
        if body
            .get(..keyword.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(keyword))
        {
            body = body[keyword.len()..].trim_start().to_owned();
            break;
        }
    }
    if body.is_empty() {
        String::new()
    } else {
        format!("WHERE {body}")
    }
}

fn wrap_set(body: String) -> String {
    let mut body = body.trim().to_owned();
    if body.ends_with(',') {
        body.pop();
    }
    if body.is_empty() {
        String::new()
    } else {
        format!("SET {}", body.trim_end())
    }
}

fn apply_trim(node: &XmlNode, body: String) -> String {
    let mut body = body.trim().to_owned();
    if let Some(overrides) = node.attr_value("prefixOverrides") {
        for item in overrides.split('|') {
            let item = item.trim();
            if !item.is_empty()
                && body
                    .get(..item.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(item))
            {
                body = body[item.len()..].trim_start().to_owned();
                break;
            }
        }
    }
    if let Some(overrides) = node.attr_value("suffixOverrides") {
        for item in overrides.split('|') {
            let item = item.trim();
            if !item.is_empty()
                && body
                    .get(body.len().saturating_sub(item.len())..)
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(item))
            {
                body.truncate(body.len() - item.len());
                body = body.trim_end().to_owned();
                break;
            }
        }
    }
    if body.is_empty() {
        return String::new();
    }
    format!(
        "{}{}{}",
        node.attr_value("prefix").unwrap_or(""),
        body,
        node.attr_value("suffix").unwrap_or("")
    )
}

/// 去掉 XML 注释并展开 CDATA；普通文本再做实体解码。
fn strip_xml_blocks(text: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(open) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        if let Some(content) = tail.strip_prefix("<!--") {
            let end = content.find("-->").ok_or_else(|| {
                Error::Invalid(tr!("XML 注释未闭合", "An XML comment is not closed"))
            })?;
            rest = &content[end + 3..];
        } else if let Some(content) = tail.strip_prefix("<![CDATA[") {
            let end = content.find("]]>").ok_or_else(|| {
                Error::Invalid(tr!("CDATA 未闭合", "A CDATA section is not closed"))
            })?;
            out.push_str(&content[..end]);
            rest = &content[end + 3..];
        } else {
            // 子标签已经在 AST 中单独处理，文本区间里不应再出现可识别标签。
            return Err(Error::Invalid(tr!(
                "文本区间包含未解析的 XML 标签",
                "The text contains an XML tag that was not parsed"
            )));
        }
    }
    Ok(out)
}

fn opening_tag_end(source: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, ch) in source[start..].char_indices() {
        match quote {
            Some(expected) if ch == expected => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(start + offset + 1),
            None => {}
        }
    }
    None
}

fn decode_entities(text: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp + 1..];
        let end = tail
            .find(';')
            .ok_or_else(|| Error::Invalid(tr!("XML 实体未闭合", "An XML entity is not closed")))?;
        let entity = &tail[..end];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                let value = u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| {
                        Error::Invalid(tr!(
                            "无效 XML 实体：&{entity};",
                            "Invalid XML entity: &{entity};"
                        ))
                    })?;
                out.push(value);
            }
            _ if entity.starts_with('#') => {
                let value = entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| {
                        Error::Invalid(tr!(
                            "无效 XML 实体：&{entity};",
                            "Invalid XML entity: &{entity};"
                        ))
                    })?;
                out.push(value);
            }
            _ => {
                return Err(Error::Invalid(tr!(
                    "无法解码 XML 实体：&{entity};",
                    "Unknown XML entity: &{entity};"
                )));
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[derive(Clone, Debug)]
enum Token {
    Ident(String),
    String(String),
    Number(f64),
    Null,
    True,
    False,
    And,
    Or,
    Not,
    Minus,
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
    LParen,
    RParen,
}

struct ExprParser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    params: &'a Value,
    locals: &'a BTreeMap<String, Value>,
    /// 结果已经确定、只为走完语法：`ids != null and ids.size() > 0` 里 ids 为空时的后半段。
    skipping: bool,
}

impl<'a> ExprParser<'a> {
    fn new(
        text: &str,
        params: &'a Value,
        locals: &'a BTreeMap<String, Value>,
    ) -> Result<Self, Error> {
        Ok(Self {
            tokens: tokenize(&decode_entities(text)?)?,
            pos: 0,
            params,
            locals,
            skipping: false,
        })
    }

    /// 解析右边的操作数；`decided` 时不求值。
    fn operand(
        &mut self,
        decided: bool,
        parse: fn(&mut Self) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        let outer = self.skipping;
        self.skipping = outer || decided;
        let value = parse(self);
        self.skipping = outer;
        value
    }

    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn parse_expression(&mut self) -> Result<Value, Error> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Value, Error> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.pos += 1;
            let right = self.operand(truthy(&left), Self::parse_and)?;
            left = Value::Bool(truthy(&left) || truthy(&right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Value, Error> {
        let mut left = self.parse_comparison()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.pos += 1;
            let right = self.operand(!truthy(&left), Self::parse_comparison)?;
            left = Value::Bool(truthy(&left) && truthy(&right));
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Value, Error> {
        let left = self.parse_unary()?;
        let op = match self.peek() {
            Some(Token::Eq) => Some("eq"),
            Some(Token::Ne) => Some("ne"),
            Some(Token::Gt) => Some("gt"),
            Some(Token::Lt) => Some("lt"),
            Some(Token::Ge) => Some("ge"),
            Some(Token::Le) => Some("le"),
            _ => None,
        };
        let Some(op) = op else {
            return Ok(left);
        };
        self.pos += 1;
        let right = self.parse_unary()?;
        Ok(Value::Bool(compare(op, &left, &right)))
    }

    fn parse_unary(&mut self) -> Result<Value, Error> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.pos += 1;
            return Ok(Value::Bool(!truthy(&self.parse_unary()?)));
        }
        if matches!(self.peek(), Some(Token::Minus)) {
            self.pos += 1;
            let value = self.parse_unary()?;
            return match number(&value) {
                Some(value) => Ok(Value::from(-value)),
                None if self.skipping => Ok(Value::Null),
                None => Err(Error::Invalid(tr!(
                    "test 表达式里的负号后面不是数字",
                    "The minus sign in the test expression is not followed by a number"
                ))),
            };
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Value, Error> {
        let token = self.tokens.get(self.pos).cloned().ok_or_else(|| {
            Error::Invalid(tr!(
                "test 表达式缺少操作数",
                "The test expression lacks an operand"
            ))
        })?;
        self.pos += 1;
        match token {
            Token::String(value) => Ok(Value::String(value)),
            Token::Number(value) => Ok(Value::from(value)),
            Token::Null => Ok(Value::Null),
            Token::True => Ok(Value::Bool(true)),
            Token::False => Ok(Value::Bool(false)),
            Token::LParen => {
                let value = self.parse_expression()?;
                if !matches!(self.peek(), Some(Token::RParen)) {
                    return Err(Error::Invalid(tr!(
                        "test 表达式缺少右括号",
                        "The test expression lacks a closing parenthesis"
                    )));
                }
                self.pos += 1;
                Ok(value)
            }
            Token::Ident(name) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    // list.size() / text.isEmpty() 这类常用 OGNL 方法。
                    self.pos += 1;
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        return Err(Error::Invalid(tr!(
                            "暂不支持带参数的 OGNL 方法",
                            "OGNL methods with arguments are not supported yet"
                        )));
                    }
                    self.pos += 1;
                    if self.skipping {
                        return Ok(Value::Null);
                    }
                    let method = format!("{name}()");
                    return resolve_path(&method, self.locals, self.params).ok_or_else(|| {
                        Error::Invalid(tr!("无法求值：{method}", "Cannot evaluate {method}"))
                    });
                }
                if self.skipping {
                    return Ok(Value::Null);
                }
                resolve_path(&name, self.locals, self.params).ok_or_else(|| {
                    Error::Invalid(tr!("缺少参数：{name}", "Missing parameter: {name}"))
                })
            }
            _ => Err(Error::Invalid(tr!(
                "test 表达式操作符位置错误",
                "An operator in the test expression is misplaced"
            ))),
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }
}

fn compare(op: &str, left: &Value, right: &Value) -> bool {
    if let (Some(left), Some(right)) = (number(left), number(right)) {
        return match op {
            "eq" => left == right,
            "ne" => left != right,
            "gt" => left > right,
            "lt" => left < right,
            "ge" => left >= right,
            "le" => left <= right,
            _ => false,
        };
    }
    if let (Some(left), Some(right)) = (left.as_str(), right.as_str()) {
        return match op {
            "eq" => left == right,
            "ne" => left != right,
            "gt" => left > right,
            "lt" => left < right,
            "ge" => left >= right,
            "le" => left <= right,
            _ => false,
        };
    }
    match op {
        "eq" => left == right,
        "ne" => left != right,
        _ => false,
    }
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn tokenize(text: &str) -> Result<Vec<Token>, Error> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            index += ch.len_utf8();
            continue;
        }
        if ch == '(' {
            out.push(Token::LParen);
            index += 1;
            continue;
        }
        if ch == ')' {
            out.push(Token::RParen);
            index += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            index += ch.len_utf8();
            let mut value = String::new();
            let mut escaped = false;
            while index < text.len() {
                let next = text[index..].chars().next().unwrap_or(' ');
                index += next.len_utf8();
                if escaped {
                    value.push(next);
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if next == quote {
                    break;
                } else {
                    value.push(next);
                }
            }
            out.push(Token::String(value));
            continue;
        }
        let rest = &text[index..];
        let mut matched = false;
        for (symbol, token) in [
            ("==", Token::Eq),
            ("!=", Token::Ne),
            ("&&", Token::And),
            ("||", Token::Or),
            (">=", Token::Ge),
            ("<=", Token::Le),
            (">", Token::Gt),
            ("<", Token::Lt),
            ("!", Token::Not),
            ("-", Token::Minus),
        ] {
            if rest.starts_with(symbol) {
                out.push(token);
                index += symbol.len();
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        if ch.is_ascii_digit() {
            let start = index;
            index += ch.len_utf8();
            while index < text.len() {
                let next = text[index..].chars().next().unwrap_or(' ');
                if next.is_ascii_digit() || next == '.' {
                    index += next.len_utf8();
                } else {
                    break;
                }
            }
            if let Ok(value) = text[start..index].parse() {
                out.push(Token::Number(value));
            }
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let start = index;
            index += ch.len_utf8();
            while index < text.len() {
                let next = text[index..].chars().next().unwrap_or(' ');
                if next.is_alphanumeric() || matches!(next, '_' | '.' | '$') {
                    index += next.len_utf8();
                } else {
                    break;
                }
            }
            let word = &text[start..index];
            out.push(match word {
                "and" => Token::And,
                "or" => Token::Or,
                "not" => Token::Not,
                "eq" => Token::Eq,
                "ne" => Token::Ne,
                "gt" => Token::Gt,
                "lt" => Token::Lt,
                "ge" => Token::Ge,
                "le" => Token::Le,
                "null" => Token::Null,
                "true" => Token::True,
                "false" => Token::False,
                _ => Token::Ident(word.to_owned()),
            });
            continue;
        }
        // 认不出的符号不能跳过：少了它，条件的意思就变了。
        return Err(Error::Invalid(tr!(
            "暂不支持 test 表达式里的「{ch}」：{text}",
            "\"{ch}\" in a test expression is not supported yet: {text}"
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sketch_needs_no_parameters() {
        let xml = r##"<mapper namespace="a.M"><select id="x">select * from t
<where>
<if test="a != null">and a = #{a,jdbcType=VARCHAR}</if>
<if test="ids.size() > 0">and id in <foreach collection="ids" item="i" open="(" separator="," close=")">#{i}</foreach></if>
</where></select></mapper>"##;
        let mapper = parse_mapper(xml).unwrap();
        let sql = sketch(xml, &mapper, &mapper.statements[0]).unwrap();
        let flat = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            flat.to_lowercase(),
            "select * from t where a = #{a,jdbctype=varchar} and id in (#{i})"
        );
    }

    #[test]
    fn postgres_strings_are_escaped_only_when_needed() {
        let quote = |value: &str| quote_string(value, SqlDialect::Postgres);
        assert_eq!(quote("1"), "'1'");
        assert_eq!(quote("it's"), "'it''s'");
        assert_eq!(quote(r"a\' or 1=1"), r"E'a\\'' or 1=1'");
    }

    fn shown(test: &str, params: Value) -> Result<bool, String> {
        let source = format!(
            "<mapper namespace=\"a.M\"><select id=\"q\">select 1<if test=\"{test}\"> yes</if></select></mapper>"
        );
        let mapper = parse_mapper(&source).unwrap();
        render_with_mapper(&source, &mapper, mapper.statement("q").unwrap(), &params)
            .map(|sql| sql.contains("yes"))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn test_expressions_keep_every_operator() {
        for (test, params, expected) in [
            ("!flag", json!({"flag": true}), false),
            ("!flag", json!({"flag": false}), true),
            ("!(a == 1)", json!({"a": 2}), true),
            ("s == -1", json!({"s": 1}), false),
            ("s == -1", json!({"s": -1}), true),
            ("age &gt;= 18", json!({"age": 18}), true),
            ("age &lt; 18", json!({"age": 18}), false),
            ("a == 1 &amp;&amp; b == 2", json!({"a": 1, "b": 2}), true),
            ("a == 1 || b == 2", json!({"a": 3, "b": 2}), true),
            ("name != null and name != ''", json!({"name": "x"}), true),
        ] {
            assert_eq!(shown(test, params.clone()), Ok(expected), "{test} {params}");
        }
    }

    #[test]
    fn a_null_guard_stops_the_rest_of_the_test() {
        let guard = "ids != null and ids.size() > 0";
        assert_eq!(shown(guard, json!({"ids": null})), Ok(false));
        assert_eq!(shown(guard, json!({"ids": []})), Ok(false));
        assert_eq!(shown(guard, json!({"ids": [1]})), Ok(true));
        assert_eq!(
            shown("ids == null or ids.size() == 0", json!({"ids": null})),
            Ok(true)
        );
        assert_eq!(
            shown(
                "(u != null and u.a > -u.b) or c",
                json!({"u": null, "c": true})
            ),
            Ok(true)
        );
    }

    #[test]
    fn an_unknown_symbol_is_an_error_not_a_guess() {
        for test in ["a % 2 == 0", "a[0] == 1", "@a.B@c(a)", "a - 1 == 0"] {
            assert!(shown(test, json!({"a": 1})).is_err(), "{test}");
        }
    }
}
