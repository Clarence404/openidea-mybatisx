//! MyBatis 动态 SQL 预览：在本地求值常见标签，不连接数据库。
use std::cell::RefCell;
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
        binds: RefCell::default(),
    };
    let sql = ctx.render(statement, &Scope::default(), 0)?;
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
        binds: RefCell::default(),
    };
    let sql = ctx.render(statement, &Scope::default(), 0)?;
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
    /// `<bind>` 的变量对后面的整条语句有效；算不出来时留着原因，用到了才报错。
    binds: RefCell<BTreeMap<String, Result<Value, String>>>,
}

/// 当前位置看得见的名字。
#[derive(Clone, Default)]
struct Scope {
    /// `<foreach>` 的 item 和 index。
    vars: BTreeMap<String, Value>,
    /// `<include>` 的 `<property>`：MyBatis 解析 XML 时就替换掉 `${名字}`，和 `#{名字}` 无关。
    props: BTreeMap<String, String>,
}

impl RenderContext<'_> {
    fn render(&self, node: &XmlNode, scope: &Scope, depth: usize) -> Result<String, Error> {
        if depth > 16 {
            return Err(Error::Invalid(tr!(
                "include 嵌套超过 16 层",
                "More than 16 nested includes"
            )));
        }
        match node.tag.as_str() {
            "select" | "insert" | "update" | "delete" | "sql" => {
                self.render_children(node, scope, depth)
            }
            "if" => {
                if self.test(&self.attr(node, "test", scope), scope)? {
                    self.render_children(node, scope, depth)
                } else {
                    Ok(String::new())
                }
            }
            "choose" => {
                for child in &node.children {
                    match child.tag.as_str() {
                        "when" => {
                            if self.test(&self.attr(child, "test", scope), scope)? {
                                return self.render_children(child, scope, depth);
                            }
                        }
                        "otherwise" => return self.render_children(child, scope, depth),
                        _ => {}
                    }
                }
                Ok(String::new())
            }
            "where" => {
                let body = self.render_children(node, scope, depth)?;
                Ok(trim_sql(&body, "WHERE", WHERE_PREFIXES, "", &[]))
            }
            "set" => {
                let body = self.render_children(node, scope, depth)?;
                Ok(trim_sql(&body, "SET", &[","], "", &[","]))
            }
            "trim" => {
                let body = self.render_children(node, scope, depth)?;
                let attr = |name| self.attr(node, name, scope);
                let (before, after) = (attr("prefixOverrides"), attr("suffixOverrides"));
                Ok(trim_sql(
                    &body,
                    &attr("prefix"),
                    &before.split('|').collect::<Vec<_>>(),
                    &attr("suffix"),
                    &after.split('|').collect::<Vec<_>>(),
                ))
            }
            "foreach" => self.render_foreach(node, scope, depth),
            "include" => self.render_include(node, scope, depth),
            "bind" => {
                self.bind(node, scope);
                Ok(String::new())
            }
            // 取主键的语句单独执行，不是这条 SQL 的一部分。
            "selectKey" => Ok(String::new()),
            "property" | "when" | "otherwise" => self.render_children(node, scope, depth),
            other => Err(Error::Invalid(tr!(
                "暂不支持动态标签 <{other}>",
                "The tag <{other}> is not supported yet"
            ))),
        }
    }

    fn render_children(
        &self,
        node: &XmlNode,
        scope: &Scope,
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
            let text = self.render_text(&self.source[cursor..child.start], scope)?;
            append_sql(&mut out, &text);
            append_sql(&mut out, &self.render(child, scope, depth)?);
            cursor = child.end;
        }
        let text = self.render_text(&self.source[cursor..close_start], scope)?;
        append_sql(&mut out, &text);
        Ok(out)
    }

    fn render_foreach(&self, node: &XmlNode, scope: &Scope, depth: usize) -> Result<String, Error> {
        let part = |name| self.attr(node, name, scope);
        let (open, separator, close) = (part("open"), part("separator"), part("close"));
        let mut out = String::new();
        if self.sketch {
            let body = self.render_children(node, scope, depth)?;
            for piece in [&open, body.trim(), &close] {
                append_sql(&mut out, piece);
            }
            return Ok(out);
        }
        let collection = part("collection");
        let value = self.resolve(&collection, scope)?.ok_or_else(|| {
            Error::Invalid(tr!(
                "foreach 集合不存在：{collection}",
                "The foreach collection is missing: {collection}"
            ))
        })?;
        // 遍历 Map 时 index 是键，item 是值。
        let items: Vec<(Value, Value)> = match value {
            Value::Array(items) => items
                .into_iter()
                .enumerate()
                .map(|(index, item)| (Value::from(index), item))
                .collect(),
            Value::Object(map) => map
                .into_iter()
                .map(|(key, item)| (Value::from(key), item))
                .collect(),
            Value::Null if part("nullable") == "true" => Vec::new(),
            _ => {
                return Err(Error::Invalid(tr!(
                    "foreach 集合不是数组：{collection}",
                    "The foreach collection is not an array: {collection}"
                )));
            }
        };
        let item_name = node.attr_value("item").unwrap_or("item");
        let index_name = node.attr_value("index").unwrap_or("index");
        let mut inner = scope.clone();
        // 集合为空时 MyBatis 连 open、close 都不写。
        if items.is_empty() {
            return Ok(out);
        }
        append_sql(&mut out, &open);
        let mut first = true;
        for (index, item) in items {
            inner.vars.insert(item_name.to_owned(), item);
            inner.vars.insert(index_name.to_owned(), index);
            let body = self.render_children(node, &inner, depth)?;
            // 这一项什么都没生成时，MyBatis 也不写分隔符。
            if body.trim().is_empty() {
                continue;
            }
            if !first {
                append_sql(&mut out, &separator);
            }
            append_sql(&mut out, &body);
            first = false;
        }
        append_sql(&mut out, &close);
        Ok(out)
    }

    fn render_include(&self, node: &XmlNode, scope: &Scope, depth: usize) -> Result<String, Error> {
        if node.attr("refid").is_none() {
            return Err(Error::Invalid(tr!(
                "<include> 缺少 refid",
                "<include> has no refid"
            )));
        }
        let refid = self.attr(node, "refid", scope);
        // refid 可以写成 `命名空间.id`；别的 Mapper 里的片段这里看不到。
        let local = self
            .mapper
            .namespace
            .as_deref()
            .and_then(|namespace| refid.strip_prefix(namespace)?.strip_prefix('.'))
            .unwrap_or(&refid);
        let fragment = self
            .mapper
            .fragments
            .iter()
            .find(|fragment| fragment.attr_value("id") == Some(local))
            .ok_or_else(|| {
                Error::Invalid(if local.contains('.') {
                    tr!(
                        "<sql id=\"{refid}\"> 在别的 Mapper 里，预览只看当前文件",
                        "<sql id=\"{refid}\"> is in another mapper. The preview reads this file only"
                    )
                } else {
                    tr!(
                        "找不到 <sql id=\"{refid}\">",
                        "<sql id=\"{refid}\"> was not found"
                    )
                })
            })?;
        let mut inner = scope.clone();
        for child in &node.children {
            if child.tag == "property"
                && let Some(name) = child.attr_value("name")
            {
                inner
                    .props
                    .insert(name.to_owned(), self.attr(child, "value", scope));
            }
        }
        self.render(fragment, &inner, depth + 1)
    }

    /// 属性值：解码实体，再换掉 `<property>` 定义的 `${名字}`。
    fn attr(&self, node: &XmlNode, name: &str, scope: &Scope) -> String {
        let raw = node.attr_value(name).unwrap_or("");
        let value = decode_entities(raw).unwrap_or_else(|_| raw.to_owned());
        // XML 规定属性值里的换行和制表符按空格算。
        apply_properties(&value.replace(['\r', '\n', '\t'], " "), &scope.props)
    }

    /// `<bind>`：算不出来时先记下原因，没用到这个变量就不影响预览。
    fn bind(&self, node: &XmlNode, scope: &Scope) {
        if self.sketch {
            return;
        }
        let name = self.attr(node, "name", scope);
        let text = self.attr(node, "value", scope);
        let value = self.evaluate(&text, scope).map_err(|error| {
            let error = match error {
                Error::Invalid(message) => message,
                other => other.to_string(),
            };
            tr!(
                "算不出 <bind name=\"{name}\"> 的值：{text}（{error}）",
                "<bind name=\"{name}\"> could not be evaluated: {text} ({error})"
            )
        });
        self.binds.borrow_mut().insert(name, value);
    }

    fn render_text(&self, text: &str, scope: &Scope) -> Result<String, Error> {
        let text = apply_properties(&strip_xml_blocks(text)?, &scope.props);
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(start) = next_placeholder(rest) {
            out.push_str(&rest[..start]);
            let (kind, expr, end) = parse_placeholder(&rest[start..])?;
            let value = self.resolve(expr, scope)?;
            if self.sketch && value.is_none() {
                out.push_str(&rest[start..start + end]);
                rest = &rest[start + end..];
                continue;
            }
            let value = value.ok_or_else(|| {
                Error::Invalid(tr!("缺少参数：{expr}", "Missing parameter: {expr}"))
            })?;
            if kind == '#' {
                out.push_str(&literal_for_dialect(&value, self.dialect)?);
            } else {
                out.push_str(&raw_value(&value)?);
            }
            rest = &rest[start + end..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn test(&self, test: &str, scope: &Scope) -> Result<bool, Error> {
        if self.sketch || test.trim().is_empty() {
            return Ok(true);
        }
        Ok(match self.evaluate(test, scope)? {
            Value::Bool(value) => value,
            Value::Number(value) => value.as_f64() != Some(0.0),
            // MyBatis 只看是不是 null：空字符串、空集合都算成立。
            value => !value.is_null(),
        })
    }

    /// 求一个 OGNL 表达式的值。
    fn evaluate(&self, text: &str, scope: &Scope) -> Result<Value, Error> {
        let lookup = |name: &str| self.lookup(name, scope);
        let mut parser = ExprParser {
            tokens: tokenize(text)?,
            pos: 0,
            lookup: &lookup,
            skipping: false,
        };
        let value = parser.parse_expression()?;
        if parser.pos < parser.tokens.len() {
            return Err(Error::Invalid(tr!(
                "无法解析 test 表达式：{text}",
                "The test expression could not be parsed: {text}"
            )));
        }
        Ok(value)
    }

    /// 一个名字的值，依次看 `<foreach>`、`<bind>`、参数。
    fn lookup(&self, name: &str, scope: &Scope) -> Result<Option<Value>, Error> {
        if let Some(value) = scope.vars.get(name) {
            return Ok(Some(value.clone()));
        }
        let given = self.params.get(name);
        match self.binds.borrow().get(name) {
            Some(Ok(value)) => return Ok(Some(value.clone())),
            // 算不出来的变量，用户可以自己把结果填进参数里。
            Some(Err(message)) if given.is_none_or(Value::is_null) => {
                return Err(Error::Invalid(message.clone()));
            }
            _ => {}
        }
        if name == WHOLE_PARAMETER {
            return Ok(Some(self.params.get("_parameter").unwrap_or(self.params)).cloned());
        }
        if given.is_some() || name != "_parameter" {
            return Ok(given.cloned());
        }
        // 只有一个简单参数时 `_parameter` 就是它，否则是全部参数。
        Ok(match self.params.as_object() {
            Some(map) if map.len() == 1 => map
                .values()
                .next()
                .filter(|value| !value.is_object() && !value.is_array())
                .or(Some(self.params))
                .cloned(),
            Some(_) => Some(self.params.clone()),
            None => None,
        })
    }

    /// `#{…}`、`${…}` 和 `collection` 里的路径，如 `user.name`、`list[0].id`。
    fn resolve(&self, path: &str, scope: &Scope) -> Result<Option<Value>, Error> {
        let path = path.trim();
        let head = path.split(['.', '[']).next().unwrap_or("");
        let rest = &path[head.len()..];
        let name = if head == "_parameter" && !rest.is_empty() {
            WHOLE_PARAMETER
        } else {
            head
        };
        Ok(self
            .lookup(name, scope)?
            .and_then(|value| walk(&value, rest)))
    }
}

/// `_parameter.name` 里的 `_parameter`：后面要取属性，指的是整个参数对象。
const WHOLE_PARAMETER: &str = "_parameter.";

/// 沿着 `.name`、`[0]`、`.size()` 往下取值；断了就是没有。
fn walk(value: &Value, path: &str) -> Option<Value> {
    let mut current = value.clone();
    for part in path.split(['.', '[']) {
        let part = part.trim_end_matches(']').trim();
        if part.is_empty() {
            continue;
        }
        current = match part.strip_suffix("()") {
            Some(method) => call_method(&current, method, &[])?,
            None => property(&current, part)?,
        };
    }
    Some(current)
}

/// 取属性。对象先看自己的字段，免得把 `page.size` 当成元素个数。
fn property(value: &Value, name: &str) -> Option<Value> {
    match value {
        Value::Object(map) if map.contains_key(name) => map.get(name).cloned(),
        Value::Array(items) => match name {
            "size" | "length" => Some(Value::from(items.len())),
            "isEmpty" => Some(Value::Bool(items.is_empty())),
            _ => items.get(name.parse::<usize>().ok()?).cloned(),
        },
        _ => None,
    }
}

/// 参数对象上常见的 Java 方法；`None` 表示不认识，由调用处报错。
fn call_method(value: &Value, name: &str, args: &[Value]) -> Option<Value> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Some(match (value, name, args) {
        (Value::Null, ..) => return None,
        (_, "equals", [other]) => Value::Bool(value == other),
        (Value::Array(items), "size", []) => Value::from(items.len()),
        (Value::Array(items), "isEmpty", []) => Value::Bool(items.is_empty()),
        (Value::Array(items), "contains", [item]) => Value::Bool(items.contains(item)),
        (Value::Array(_), "get", [index]) => property(value, &index.as_u64()?.to_string())?,
        (Value::Object(map), "size", []) => Value::from(map.len()),
        (Value::Object(map), "isEmpty", []) => Value::Bool(map.is_empty()),
        (Value::Object(map), "containsKey", [Value::String(key)]) => {
            Value::Bool(map.contains_key(key))
        }
        (Value::Object(map), "get", [Value::String(key)]) => {
            map.get(key).cloned().unwrap_or(Value::Null)
        }
        // `getName()`、`isActive()` 就是属性。
        (Value::Object(map), _, []) => {
            let field = name.strip_prefix("get").or(name.strip_prefix("is"))?;
            let mut chars = field.chars();
            let first = chars.next()?.to_lowercase().collect::<String>();
            map.get(&(first + chars.as_str()))?.clone()
        }
        (Value::String(_) | Value::Number(_) | Value::Bool(_), "toString", []) => {
            Value::String(java_text(value)?)
        }
        (Value::String(this), _, []) => match name {
            // Java 的 length() 数的是 UTF-16 单元。
            "length" => Value::from(this.encode_utf16().count()),
            "isEmpty" => Value::Bool(this.is_empty()),
            "isBlank" => Value::Bool(this.trim().is_empty()),
            "trim" => Value::from(this.trim()),
            // 枚举参数的 `${interval.name()}`：填的就是名字。
            "name" => Value::from(this.as_str()),
            "toUpperCase" => Value::from(this.to_uppercase()),
            "toLowerCase" => Value::from(this.to_lowercase()),
            _ => return None,
        },
        (Value::String(this), _, [other]) => {
            let other = text(other)?;
            match name {
                "equalsIgnoreCase" => Value::Bool(this.to_lowercase() == other.to_lowercase()),
                "contains" => Value::Bool(this.contains(&other)),
                "startsWith" => Value::Bool(this.starts_with(&other)),
                "endsWith" => Value::Bool(this.ends_with(&other)),
                "concat" => Value::from(format!("{this}{other}")),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// `@…StringUtils@isNotBlank(x)` 这类判空工具；别的静态方法不知道做什么。
fn call_static(class: &str, name: &str, args: &[Value]) -> Option<Value> {
    let class = class.rsplit('.').next().unwrap_or(class);
    let [value] = args else { return None };
    if class == "Objects" {
        return match name {
            "nonNull" => Some(Value::Bool(!value.is_null())),
            "isNull" => Some(Value::Bool(value.is_null())),
            _ => None,
        };
    }
    let known = [
        "StringUtils",
        "StringUtil",
        "StrUtil",
        "CollectionUtils",
        "CollectionUtil",
        "CollUtil",
        "ObjectUtils",
        "ObjectUtil",
    ];
    if !known.iter().any(|suffix| class.ends_with(suffix)) {
        return None;
    }
    let empty = match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    };
    let blank = empty || value.as_str().is_some_and(|text| text.trim().is_empty());
    Some(Value::Bool(match name {
        "isEmpty" => empty,
        "isNotEmpty" | "hasLength" => !empty,
        "isBlank" => blank,
        "isNotBlank" | "hasText" => !blank,
        _ => return None,
    }))
}

/// 换掉 `<include>` 的 `<property>` 定义过的 `${名字}`，别的原样保留。
fn apply_properties(text: &str, props: &BTreeMap<String, String>) -> String {
    if props.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let known = inner
            .find('}')
            .and_then(|end| Some((end, props.get(inner[..end].trim())?)));
        match known {
            Some((end, value)) => {
                out.push_str(&rest[..start]);
                out.push_str(value);
                rest = &inner[end + 1..];
            }
            None => {
                out.push_str(&rest[..start + 2]);
                rest = inner;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 接上一段 SQL。MyBatis 在相邻的片段之间放一个空格，否则 `1` 和 `and` 会连成一个词。
fn append_sql(out: &mut String, piece: &str) {
    let open = |c: char| c.is_whitespace() || matches!(c, '(' | ',');
    let close = |c: char| c.is_whitespace() || matches!(c, ')' | ',');
    if !out.is_empty() && !piece.is_empty() && !out.ends_with(open) && !piece.starts_with(close) {
        out.push(' ');
    }
    out.push_str(piece);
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
        // MyBatis 的 `${}` 遇到 null 什么都不写。
        Value::Null => Ok(String::new()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => Ok(value.clone()),
        _ => Err(Error::Invalid(tr!(
            "${{}} 仅支持标量值",
            "${{}} must be a single value"
        ))),
    }
}

/// `<where>` 只去掉后面跟着空白的 AND / OR，`ORDER_NO` 开头的条件不能动。
const WHERE_PREFIXES: &[&str] = &[
    "AND ", "OR ", "AND\n", "OR\n", "AND\r", "OR\r", "AND\t", "OR\t",
];

/// `<trim>`、`<where>`、`<set>` 的共同规则：去掉多余的头尾，有内容才加前后缀。
fn trim_sql(body: &str, prefix: &str, before: &[&str], suffix: &str, after: &[&str]) -> String {
    let mut body = body.trim();
    if body.is_empty() {
        return String::new();
    }
    // 比较时带着写出来的空格（`AND `），删的时候只删词本身，和 MyBatis 一样。
    let starts = |text: &str, word: &str| {
        text.get(..word.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(word))
    };
    let ends = |text: &str, word: &str| {
        text.len()
            .checked_sub(word.len())
            .and_then(|at| text.get(at..))
            .is_some_and(|tail| tail.eq_ignore_ascii_case(word))
    };
    if let Some(word) = before
        .iter()
        .find(|word| !word.trim().is_empty() && starts(body, word))
    {
        body = body[word.trim().len()..].trim_start();
    }
    if let Some(word) = after
        .iter()
        .find(|word| !word.trim().is_empty() && ends(body, word.trim()))
    {
        body = body[..body.len() - word.trim().len()].trim_end();
    }
    if body.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for piece in [prefix.trim(), body, suffix.trim()] {
        append_sql(&mut out, piece);
    }
    out
}

/// 去掉 XML 注释并展开 CDATA；只有普通文本要解码实体，CDATA 里的 `&` 就是它自己。
fn strip_xml_blocks(text: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(open) = rest.find('<') else {
            out.push_str(&decode_entities(rest)?);
            break;
        };
        out.push_str(&decode_entities(&rest[..open])?);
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

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Value(Value),
    And,
    Or,
    Not,
    Plus,
    Minus,
    Compare(Comparison),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Comma,
    At,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Comparison {
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
}

struct ExprParser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    lookup: &'a dyn Fn(&str) -> Result<Option<Value>, Error>,
    /// 结果已经确定、只为走完语法：`ids != null and ids.size() > 0` 里 ids 为空时的后半段。
    skipping: bool,
}

impl ExprParser<'_> {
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

    fn accept(&mut self, token: &Token) -> bool {
        let found = self.tokens.get(self.pos) == Some(token);
        self.pos += usize::from(found);
        found
    }

    fn expect(&mut self, token: &Token) -> Result<(), Error> {
        if self.accept(token) {
            return Ok(());
        }
        Err(Error::Invalid(tr!(
            "test 表达式缺少右括号",
            "The test expression lacks a closing parenthesis"
        )))
    }

    // OGNL 的 and / or 返回的是操作数本身，不是布尔值。
    fn parse_expression(&mut self) -> Result<Value, Error> {
        let mut left = self.parse_and()?;
        while self.accept(&Token::Or) {
            let decided = ognl_bool(&left);
            let right = self.operand(decided, Self::parse_and)?;
            if !decided {
                left = right;
            }
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Value, Error> {
        let mut left = self.parse_comparison()?;
        while self.accept(&Token::And) {
            let decided = !ognl_bool(&left);
            let right = self.operand(decided, Self::parse_comparison)?;
            if !decided {
                left = right;
            }
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Value, Error> {
        let left = self.parse_sum()?;
        let Some(Token::Compare(op)) = self.tokens.get(self.pos).cloned() else {
            return Ok(left);
        };
        self.pos += 1;
        let right = self.parse_sum()?;
        if self.skipping {
            return Ok(Value::Null);
        }
        compare(op, &left, &right).map(Value::Bool)
    }

    fn parse_sum(&mut self) -> Result<Value, Error> {
        let mut left = self.parse_unary()?;
        loop {
            let minus = self.accept(&Token::Minus);
            if !minus && !self.accept(&Token::Plus) {
                return Ok(left);
            }
            let right = self.parse_unary()?;
            if !self.skipping {
                left = add(&left, &right, minus)?;
            }
        }
    }

    fn parse_unary(&mut self) -> Result<Value, Error> {
        if self.accept(&Token::Not) {
            return Ok(Value::Bool(!ognl_bool(&self.parse_unary()?)));
        }
        if self.accept(&Token::Minus) {
            let value = self.parse_unary()?;
            if self.skipping {
                return Ok(Value::Null);
            }
            if !value.is_number() {
                return Err(Error::Invalid(tr!(
                    "test 表达式里的负号后面不是数字",
                    "The minus sign in the test expression is not followed by a number"
                )));
            }
            return add(&Value::from(0), &value, true);
        }
        self.parse_path()
    }

    /// 一个值，后面可以跟 `.name`、`.method(…)`、`[0]`。
    fn parse_path(&mut self) -> Result<Value, Error> {
        let (mut value, mut path) = self.parse_primary()?;
        loop {
            if self.accept(&Token::LBracket) {
                let index = self.parse_expression()?;
                self.expect(&Token::RBracket)?;
                let index = java_text(&index).unwrap_or_default();
                path = format!("{path}[{index}]");
                value = self.found(property(&value, &index), &path)?;
                continue;
            }
            if !self.accept(&Token::Dot) {
                return Ok(value);
            }
            let name = self.name()?;
            if self.accept(&Token::LParen) {
                let args = self.arguments()?;
                path = format!("{path}.{name}()");
                let result = call_method(&value, &name, &args);
                if result.is_none() && !self.skipping {
                    return Err(Error::Invalid(tr!(
                        "无法求值：{path}",
                        "Cannot evaluate {path}"
                    )));
                }
                value = result.unwrap_or(Value::Null);
            } else {
                path = format!("{path}.{name}");
                value = self.found(property(&value, &name), &path)?;
            }
        }
    }

    fn found(&self, value: Option<Value>, path: &str) -> Result<Value, Error> {
        if self.skipping {
            return Ok(Value::Null);
        }
        value.ok_or_else(|| Error::Invalid(tr!("缺少参数：{path}", "Missing parameter: {path}")))
    }

    fn name(&mut self) -> Result<String, Error> {
        match self.tokens.get(self.pos) {
            Some(Token::Ident(name)) => {
                self.pos += 1;
                Ok(name.clone())
            }
            _ => Err(misplaced()),
        }
    }

    /// 左括号之后的实参，连同右括号。
    fn arguments(&mut self) -> Result<Vec<Value>, Error> {
        let mut args = Vec::new();
        if self.accept(&Token::RParen) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expression()?);
            if !self.accept(&Token::Comma) {
                self.expect(&Token::RParen)?;
                return Ok(args);
            }
        }
    }

    /// 返回值和它的写法；写法用在报错里。
    fn parse_primary(&mut self) -> Result<(Value, String), Error> {
        let token = self.tokens.get(self.pos).cloned().ok_or_else(|| {
            Error::Invalid(tr!(
                "test 表达式缺少操作数",
                "The test expression lacks an operand"
            ))
        })?;
        self.pos += 1;
        match token {
            Token::Value(value) => {
                let path = java_text(&value).unwrap_or_default();
                Ok((value, path))
            }
            Token::LParen => {
                let value = self.parse_expression()?;
                self.expect(&Token::RParen)?;
                Ok((value, "(…)".into()))
            }
            Token::Ident(name) => {
                let value = if self.skipping {
                    None
                } else {
                    let whole =
                        name == "_parameter" && self.tokens.get(self.pos) == Some(&Token::Dot);
                    (self.lookup)(if whole { WHOLE_PARAMETER } else { &name })?
                };
                Ok((self.found(value, &name)?, name))
            }
            Token::At => self.static_call(),
            _ => Err(misplaced()),
        }
    }

    /// `@包名.类名@方法(…)`
    fn static_call(&mut self) -> Result<(Value, String), Error> {
        let mut class = self.name()?;
        while self.accept(&Token::Dot) {
            class = format!("{class}.{}", self.name()?);
        }
        if !self.accept(&Token::At) {
            return Err(misplaced());
        }
        let name = self.name()?;
        let path = format!("@{class}@{name}");
        let result = if self.accept(&Token::LParen) {
            let args = self.arguments()?;
            call_static(&class, &name, &args)
        } else {
            None
        };
        match result {
            Some(value) => Ok((value, path)),
            None if self.skipping => Ok((Value::Null, path)),
            None => Err(Error::Invalid(tr!(
                "预览不会运行 Java 代码，算不出 {path}",
                "The preview does not run Java code, so {path} has no value"
            ))),
        }
    }
}

fn misplaced() -> Error {
    Error::Invalid(tr!(
        "test 表达式操作符位置错误",
        "An operator in the test expression is misplaced"
    ))
}

/// OGNL 内部（`!`、`and`、`or`）的真假；字符串只有 `"true"` 算真。
fn ognl_bool(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => value.eq_ignore_ascii_case("true"),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 拼进字符串时的样子；集合和对象取决于 Java 的 toString，这里不知道。
fn java_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("null".into()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::String(value) => Some(value.clone()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// OGNL 的加减：有一边是字符串时 `+` 就是拼接。
fn add(left: &Value, right: &Value, minus: bool) -> Result<Value, Error> {
    if !minus
        && (left.is_string() || right.is_string())
        && let (Some(left), Some(right)) = (java_text(left), java_text(right))
    {
        return Ok(Value::String(left + &right));
    }
    if let (Some(left), Some(right)) = (left.as_i64(), right.as_i64()) {
        let sum = if minus {
            left.checked_sub(right)
        } else {
            left.checked_add(right)
        };
        if let Some(sum) = sum {
            return Ok(Value::from(sum));
        }
    }
    if let (Some(left), Some(right)) = (left.as_f64(), right.as_f64()) {
        return Ok(Value::from(if minus { left - right } else { left + right }));
    }
    Err(Error::Invalid(tr!(
        "加减的两边不是数字或字符串",
        "Only numbers and strings can be added or subtracted"
    )))
}

/// 按 OGNL 的规则比较：一边是数字、另一边是字符串时都换成数字，`0 == ''` 因此成立。
fn compare(op: Comparison, left: &Value, right: &Value) -> Result<bool, Error> {
    use std::cmp::Ordering;
    let equality = matches!(op, Comparison::Eq | Comparison::Ne);
    // 数组、集合和 `''` 比较只是不相等（用 MyBatis 3.5.11 试过）；枚举和普通对象会报错。
    if (left.is_object() && right.is_string()) || (left.is_string() && right.is_object()) {
        return Err(Error::Invalid(tr!(
            "对象不能和字符串比较，MyBatis 会报 invalid comparison",
            "An object cannot be compared with a string. MyBatis reports an invalid comparison"
        )));
    }
    let order = match (left, right) {
        (Value::String(left), Value::String(right)) => Some(left.cmp(right)),
        _ if equality
            && [left, right]
                .iter()
                .any(|v| v.is_null() || v.is_array() || v.is_object()) =>
        {
            (left == right).then_some(Ordering::Equal)
        }
        _ => match (left.as_i64(), right.as_i64()) {
            // 雪花 id 超出浮点数的精度，整数要直接比。
            (Some(left), Some(right)) => Some(left.cmp(&right)),
            _ => ognl_number(left)?.partial_cmp(&ognl_number(right)?),
        },
    };
    Ok(match op {
        Comparison::Eq => order == Some(Ordering::Equal),
        Comparison::Ne => order != Some(Ordering::Equal),
        Comparison::Gt => order == Some(Ordering::Greater),
        Comparison::Lt => order == Some(Ordering::Less),
        Comparison::Ge => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
        Comparison::Le => matches!(order, Some(Ordering::Less | Ordering::Equal)),
    })
}

fn ognl_number(value: &Value) -> Result<f64, Error> {
    let number = match value {
        Value::Null => Some(0.0),
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        Value::Number(value) => value.as_f64(),
        Value::String(text) if text.trim().is_empty() => Some(0.0),
        Value::String(text) => text.trim().parse().ok(),
        Value::Array(_) | Value::Object(_) => None,
    };
    number.ok_or_else(|| {
        let shown = java_text(value).unwrap_or_else(|| "[…]".into());
        Error::Invalid(tr!(
            "「{shown}」不能和数字比较，MyBatis 执行到这里也会报错",
            "\"{shown}\" cannot be compared with a number. MyBatis fails here as well"
        ))
    })
}

fn tokenize(text: &str) -> Result<Vec<Token>, Error> {
    use Comparison::{Eq, Ge, Gt, Le, Lt, Ne};
    let symbols = [
        ("==", Token::Compare(Eq)),
        ("!=", Token::Compare(Ne)),
        ("&&", Token::And),
        ("||", Token::Or),
        (">=", Token::Compare(Ge)),
        ("<=", Token::Compare(Le)),
        (">", Token::Compare(Gt)),
        ("<", Token::Compare(Lt)),
        ("!", Token::Not),
        ("+", Token::Plus),
        ("-", Token::Minus),
        ("(", Token::LParen),
        (")", Token::RParen),
        ("[", Token::LBracket),
        ("]", Token::RBracket),
        (".", Token::Dot),
        (",", Token::Comma),
        ("@", Token::At),
    ];
    let word_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(ch) = rest.chars().next() {
        if ch == '\'' || ch == '"' {
            let mut value = String::new();
            let mut chars = rest[1..].char_indices();
            let end = loop {
                match chars.next() {
                    Some((at, c)) if c == ch => break at + 2,
                    Some((_, '\\')) => value.extend(chars.next().map(|(_, c)| c)),
                    Some((_, c)) => value.push(c),
                    None => {
                        return Err(Error::Invalid(tr!(
                            "test 表达式的引号没有成对：{text}",
                            "A quote in the test expression is not closed: {text}"
                        )));
                    }
                }
            };
            out.push(Token::Value(Value::String(value)));
            rest = rest[end..].trim_start();
            continue;
        }
        if let Some((symbol, token)) = symbols.iter().find(|(s, _)| rest.starts_with(s)) {
            out.push(token.clone());
            rest = rest[symbol.len()..].trim_start();
            continue;
        }
        let end = rest.find(|c| !word_char(c)).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        if ch.is_ascii_digit() {
            // `1.5` 的小数部分。
            let fraction = tail
                .strip_prefix('.')
                .filter(|t| t.starts_with(|c: char| c.is_ascii_digit()))
                .map_or(0, |t| 1 + t.find(|c| !word_char(c)).unwrap_or(t.len()));
            let number = &rest[..end + fraction];
            // `100L`、`0.5B` 的后缀只说明类型。
            let digits = number
                .strip_suffix(['l', 'L', 'f', 'F', 'd', 'D', 'b', 'B', 'h', 'H'])
                .unwrap_or(number);
            let value = digits
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| digits.parse::<f64>().map(Value::from));
            let value = value.map_err(|_| {
                Error::Invalid(tr!(
                    "无法解析 test 表达式：{text}",
                    "The test expression could not be parsed: {text}"
                ))
            })?;
            out.push(Token::Value(value));
            rest = rest[number.len()..].trim_start();
            continue;
        }
        // `req.eq`、`page.not` 里的词是属性名，不是运算符。
        let member = out.last() == Some(&Token::Dot);
        out.push(match word {
            // 认不出的符号不能跳过：少了它，条件的意思就变了。
            "" => {
                return Err(Error::Invalid(tr!(
                    "暂不支持 test 表达式里的「{ch}」：{text}",
                    "\"{ch}\" in a test expression is not supported yet: {text}"
                )));
            }
            _ if member => Token::Ident(word.to_owned()),
            "and" => Token::And,
            "or" => Token::Or,
            "not" => Token::Not,
            "eq" => Token::Compare(Eq),
            "ne" | "neq" => Token::Compare(Ne),
            "gt" => Token::Compare(Gt),
            "lt" => Token::Compare(Lt),
            "ge" | "gte" => Token::Compare(Ge),
            "le" | "lte" => Token::Compare(Le),
            "null" => Token::Value(Value::Null),
            "true" => Token::Value(Value::Bool(true)),
            "false" => Token::Value(Value::Bool(false)),
            _ => Token::Ident(word.to_owned()),
        });
        rest = tail.trim_start();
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
        for test in ["a % 2 == 0", "a[0] == 1", "@a.B@c(a)", "a in {1, 2}"] {
            assert!(shown(test, json!({"a": 1})).is_err(), "{test}");
        }
    }
}
