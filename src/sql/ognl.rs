//! `test="…"` 里的表达式（OGNL 的一部分）。看不懂的直接报错，不猜。
use crate::sql::preview::WHOLE_PARAMETER;
use openidea_plugin::Error;
use serde_json::Value;

/// 沿着 `.name`、`[0]`、`.size()` 往下取值；断了就是没有。
pub fn walk(value: &Value, path: &str) -> Option<Value> {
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
pub fn property(value: &Value, name: &str) -> Option<Value> {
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
pub fn call_method(value: &Value, name: &str, args: &[Value]) -> Option<Value> {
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
pub fn call_static(class: &str, name: &str, args: &[Value]) -> Option<Value> {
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

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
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
pub enum Comparison {
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
}

pub struct ExprParser<'a> {
    pub tokens: Vec<Token>,
    pub pos: usize,
    pub lookup: &'a dyn Fn(&str) -> Result<Option<Value>, Error>,
    /// 结果已经确定、只为走完语法：`ids != null and ids.size() > 0` 里 ids 为空时的后半段。
    pub skipping: bool,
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
    pub fn parse_expression(&mut self) -> Result<Value, Error> {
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

pub fn misplaced() -> Error {
    Error::Invalid(tr!(
        "test 表达式操作符位置错误",
        "An operator in the test expression is misplaced"
    ))
}

/// OGNL 内部（`!`、`and`、`or`）的真假；字符串只有 `"true"` 算真。
pub fn ognl_bool(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => value.eq_ignore_ascii_case("true"),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 拼进字符串时的样子；集合和对象取决于 Java 的 toString，这里不知道。
pub fn java_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("null".into()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::String(value) => Some(value.clone()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// OGNL 的加减：有一边是字符串时 `+` 就是拼接。
pub fn add(left: &Value, right: &Value, minus: bool) -> Result<Value, Error> {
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
pub fn compare(op: Comparison, left: &Value, right: &Value) -> Result<bool, Error> {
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

pub fn ognl_number(value: &Value) -> Result<f64, Error> {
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

pub fn tokenize(text: &str) -> Result<Vec<Token>, Error> {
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
