//! 语句要填哪些参数，填的内容怎么变成 MyBatis 的参数。
use crate::syntax::xml::{MapperXml, XmlNode, param_refs, parse_mapper};
use openidea_plugin::{Error, Invocation};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlParamType {
    String,
    Number,
    Boolean,
    Array,
}

impl SqlParamType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlParamSpec {
    pub name: String,
    pub default_type: SqlParamType,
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
pub fn sample_item(source: &str, node: &XmlNode, collection: &str) -> Value {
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
pub fn apply_java_types(
    project: &openidea_plugin::Project,
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
    params: &mut [SqlParamSpec],
) {
    let method = mapper
        .namespace
        .as_deref()
        .and_then(|ns| crate::project::java_files::find_java_by_namespace(project, ns))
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
    let names =
        crate::codegen::statement_names::statement_names(project, Some(&java), &method, body);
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

pub fn param_type_of(ty: &str) -> Option<SqlParamType> {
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

pub fn declares_bind(node: &XmlNode, name: &str) -> bool {
    (node.tag == "bind" && node.attr_value("name").map(str::trim) == Some(name.trim()))
        || node.children.iter().any(|child| declares_bind(child, name))
}

/// 将网页表单字段转换为 MyBatis 求值上下文，并支持点号嵌套参数与 JSON 数组。
pub fn form_parameters(params: &[SqlParamSpec], fields: &Value) -> Result<Value, Error> {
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
pub fn ensure_exact_numbers(name: &str, json: &str) -> Result<(), Error> {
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
pub fn decimal_digits(number: &str) -> (bool, String, i64) {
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
pub fn insert_parameter(
    root: &mut Map<String, Value>,
    name: &str,
    value: Value,
) -> Result<(), Error> {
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
pub fn collect_statement_params(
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

pub fn record_param(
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
pub fn collect_node_params(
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

pub fn node_inner_bounds(source: &str, node: &XmlNode) -> Option<(usize, usize)> {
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
pub fn strip_xml_comments(text: &str) -> String {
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

/// 从动态标签的 test 表达式收集外部参数路径，跳过字符串字面量与 `.size()` 等方法段。
pub fn collect_test_names_with_locals(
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

pub fn decode_basic_xml_entities(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
#[path = "params_tests.rs"]
mod tests;
