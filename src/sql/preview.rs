//! 动态 SQL：按参数展开 `<if>`、`<foreach>` 等标签。
use crate::sql::dialect::{SqlDialect, literal_for_dialect, raw_value};
use crate::sql::ognl::{ExprParser, tokenize, walk};
use crate::syntax::text::byte_at;
use crate::syntax::xml::{MapperXml, XmlNode, parse_mapper};
use openidea_plugin::{Error, Invocation};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;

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
    crate::view::show(json!({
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

pub struct RenderContext<'a> {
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
pub struct Scope {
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
pub const WHOLE_PARAMETER: &str = "_parameter.";

/// 换掉 `<include>` 的 `<property>` 定义过的 `${名字}`，别的原样保留。
pub fn apply_properties(text: &str, props: &BTreeMap<String, String>) -> String {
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
pub fn append_sql(out: &mut String, piece: &str) {
    let open = |c: char| c.is_whitespace() || matches!(c, '(' | ',');
    let close = |c: char| c.is_whitespace() || matches!(c, ')' | ',');
    if !out.is_empty() && !piece.is_empty() && !out.ends_with(open) && !piece.starts_with(close) {
        out.push(' ');
    }
    out.push_str(piece);
}

pub fn next_placeholder(text: &str) -> Option<usize> {
    [text.find("#{"), text.find("${")]
        .into_iter()
        .flatten()
        .min()
}

pub fn parse_placeholder(text: &str) -> Result<(char, &str, usize), Error> {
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

/// `<where>` 只去掉后面跟着空白的 AND / OR，`ORDER_NO` 开头的条件不能动。
pub const WHERE_PREFIXES: &[&str] = &[
    "AND ", "OR ", "AND\n", "OR\n", "AND\r", "OR\r", "AND\t", "OR\t",
];

/// `<trim>`、`<where>`、`<set>` 的共同规则：去掉多余的头尾，有内容才加前后缀。
pub fn trim_sql(body: &str, prefix: &str, before: &[&str], suffix: &str, after: &[&str]) -> String {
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
pub fn strip_xml_blocks(text: &str) -> Result<String, Error> {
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

pub fn opening_tag_end(source: &str, start: usize) -> Option<usize> {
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

pub fn decode_entities(text: &str) -> Result<String, Error> {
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

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
