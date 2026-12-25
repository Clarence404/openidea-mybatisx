//! 将 MyBatis 系列 JDBC 日志还原为可阅读的 SQL；不执行查询。
use std::collections::BTreeMap;

use openidea_plugin::{Error, host};

#[derive(Clone, Debug)]
pub struct ParsedStatement {
    pub preparing: String,
    pub parameters: String,
    pub executable_sql: String,
    /// 识别出的日志格式（mybatis / hibernate / p6spy / log4jdbc / druid）。
    pub format: &'static str,
}

/// 批量解析结果：单条失败不会中断整批还原，错误按条目给出。
#[derive(Clone, Debug, Default)]
pub struct ParseOutcome {
    pub entries: Vec<ParsedStatement>,
    pub errors: Vec<String>,
}

pub fn convert_clipboard() -> Result<String, Error> {
    let content = host::read_clipboard()
        .map_err(|_| {
            Error::Invalid(
                tr!("未授权读取剪贴板：请在 设置 → 插件 → MyBatisX → 权限 中允许 clipboard.read", "Reading the clipboard is not allowed. Allow clipboard.read in Settings > Plugins > MyBatisX > Permissions"),
            )
        })?
        .text
        .ok_or_else(|| Error::Invalid(tr!("剪贴板没有文本", "The clipboard has no text")))?;
    let sql = convert(&content)?;
    // 还原结果本身有价值，剪贴板写权限缺失时用对话框展示，避免整条命令失败。
    if host::copy_to_clipboard(&sql).is_ok() {
        return Ok(sql);
    }
    host::input_multiline(
        &tr!(
            "MyBatisX SQL 日志还原（未授权写入剪贴板，可手动复制）",
            "MyBatisX SQL log (the clipboard is not allowed, copy it by hand)"
        ),
        Some(&sql),
    )?;
    Ok(tr!(
        "已还原 SQL；剪贴板未授权，未自动复制",
        "SQL restored. It was not copied because the clipboard is not allowed"
    ))
}

pub fn convert(log: &str) -> Result<String, Error> {
    let outcome = parse_entries_detailed(log)?;
    if let Some(error) = outcome.errors.first() {
        return Err(Error::Invalid(error.clone()));
    }
    Ok(outcome
        .entries
        .into_iter()
        .map(|entry| entry.executable_sql)
        .collect::<Vec<_>>()
        .join(";\n"))
}

/// 简单调用入口：遇到错误条目时直接失败并返回首条错误。
#[allow(dead_code)]
pub fn parse_entries(log: &str) -> Result<Vec<ParsedStatement>, Error> {
    let outcome = parse_entries_detailed(log)?;
    if let Some(error) = outcome.errors.first() {
        return Err(Error::Invalid(error.clone()));
    }
    Ok(outcome.entries)
}

#[derive(Clone, Debug)]
enum ParamInput {
    /// MyBatis 风格的 `value(Type), value(Type)` 文本。
    MyBatis(String),
    /// Hibernate binding 日志逐条收集到的（原始值, 类型）。
    Typed(Vec<(String, String)>),
    /// p6spy / Druid 直接打印的 SQL 字面量列表。
    Literals(String),
}

#[derive(Clone, Debug)]
struct Pending {
    sql: String,
    params: Option<ParamInput>,
    bindings: BTreeMap<usize, (String, String)>,
    format: &'static str,
    saw_binding: bool,
}

impl Pending {
    fn new(sql: String, format: &'static str) -> Self {
        Self {
            sql,
            params: None,
            bindings: BTreeMap::new(),
            format,
            saw_binding: false,
        }
    }
}

/// 解析日志中的全部语句；失败条目记录在第 N 条错误里而不影响其他条目。
pub fn parse_entries_detailed(log: &str) -> Result<ParseOutcome, Error> {
    let mut outcome = ParseOutcome::default();
    let mut pending: Option<Pending> = None;
    for line in log.lines() {
        let raw_line = line;
        let lower = line.to_ascii_lowercase();
        if let Some((_, rest)) = line.split_once("Preparing:") {
            finish(&mut pending, &mut outcome);
            pending = Some(Pending::new(rest.trim().to_owned(), "mybatis"));
            continue;
        }
        if let Some((_, rest)) = line.split_once("Parameters:") {
            if let Some(pending) = pending.as_mut() {
                pending.params = Some(ParamInput::MyBatis(rest.trim().to_owned()));
            }
            continue;
        }
        // Hibernate 5/6：`Hibernate: select ... ?` 加若干 binding parameter 行。
        if let Some((_, rest)) = line.split_once("Hibernate:") {
            finish(&mut pending, &mut outcome);
            pending = Some(Pending::new(rest.trim().to_owned(), "hibernate"));
            continue;
        }
        if lower.contains("binding parameter") {
            if let Some(pending) = pending.as_mut()
                && let Some((index, value, kind)) = parse_binding(raw_line)
            {
                pending.bindings.insert(index, (value, kind));
                pending.saw_binding = true;
            }
            continue;
        }
        // Druid：`{...} executed sql : select ...` + `{...} parameters : [...]`。
        if let Some(pos) = lower.find("executed sql")
            && let Some(colon) = line[pos..].find(':')
        {
            finish(&mut pending, &mut outcome);
            let rest = line[pos + colon + 1..].trim();
            pending = Some(Pending::new(rest.to_owned(), "druid"));
            continue;
        }
        if let Some(pos) = lower
            .find("parameters :")
            .or_else(|| lower.find("parameters:"))
            .filter(|_| !lower.contains("binding parameter"))
        {
            if let Some(pending) = pending.as_mut()
                && pending.format == "druid"
            {
                let rest = line[pos..]
                    .split_once(':')
                    .map(|(_, rest)| rest.trim())
                    .unwrap_or("");
                pending.params = Some(ParamInput::Literals(rest.to_owned()));
            }
            continue;
        }
        // log4jdbc：`... | SQL: select ...`。
        if let Some(pos) = lower.find("sql:")
            && !lower.contains("statement")
            && !lower.contains("preparing")
            && !lower.contains("executed sql")
        {
            let rest = line[pos + 4..].trim();
            if rest
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
            {
                finish(&mut pending, &mut outcome);
                pending = Some(Pending::new(rest.to_owned(), "log4jdbc"));
                continue;
            }
        }
        // p6spy：`... | statement | connection N | url ... | SELECT ... | params: ...`。
        if let Some(rest) = p6spy_statement(line) {
            finish(&mut pending, &mut outcome);
            let (sql_part, params) = split_p6spy_params(&rest);
            let sql = sql_part
                .rsplit('|')
                .map(str::trim)
                .rfind(|part| {
                    !part.is_empty() && !part.starts_with("connection ") && !part.contains("url ")
                })
                .unwrap_or("")
                .to_owned();
            if !sql.is_empty() {
                let mut entry = Pending::new(sql, "p6spy");
                if let Some(params) = params {
                    entry.params = Some(ParamInput::Literals(params));
                }
                pending = Some(entry);
            }
            continue;
        }
        // log4jdbc 的 `Parameters:` 后的裸参数行：`value(Type), ...` 已在上面 Parameters 分支处理。
    }
    finish(&mut pending, &mut outcome);
    if outcome.entries.is_empty() && outcome.errors.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到 Preparing/Parameters、Hibernate、p6spy 或 log4jdbc 日志",
            "No Preparing/Parameters, Hibernate, p6spy or log4jdbc log was found"
        )));
    }
    Ok(outcome)
}

fn finish(pending: &mut Option<Pending>, outcome: &mut ParseOutcome) {
    let Some(entry) = pending.take() else {
        return;
    };
    let index = outcome.entries.len() + outcome.errors.len() + 1;
    let params = if entry.saw_binding {
        Some(ParamInput::Typed(
            entry.bindings.into_values().collect::<Vec<_>>(),
        ))
    } else {
        entry.params
    };
    match finish_entry(entry.sql.clone(), params, entry.format) {
        Ok(parsed) => outcome.entries.push(parsed),
        Err(error) => outcome.errors.push(tr!(
            "第 {index} 条 SQL 还原失败：{error}（{}）",
            "SQL {index} could not be restored: {error} ({})",
            abbreviate(&entry.sql, 80)
        )),
    }
}

fn abbreviate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
}

/// 解析 Hibernate binding 行，兼容 5.x 与 6.3 两种格式。
/// 5.x：`binding parameter [1] as [VARCHAR] - [foo]`
/// 6.3：`binding parameter (1:VARCHAR) <-[foo]`
fn parse_binding(line: &str) -> Option<(usize, String, String)> {
    let pos = line.find("binding parameter")?;
    let rest = line[pos + "binding parameter".len()..].trim_start();
    let mut chars = rest.chars();
    let open = chars.next()?;
    let close = match open {
        '[' => ']',
        '(' => ')',
        _ => return None,
    };
    let first_end = rest.find(close)?;
    let first = &rest[1..first_end];
    let (index_part, kind_part) = if open == '(' {
        let (index, kind) = first.split_once(':')?;
        (index.trim(), kind.trim())
    } else {
        let index = first.trim();
        let after = rest[first_end + 1..].trim_start();
        let kind = after
            .strip_prefix("as ")?
            .split_once('[')
            .map(|(_, rest)| rest.split_once(']').map(|(kind, _)| kind))
            .and_then(|inner| inner)
            .unwrap_or("");
        (index, kind)
    };
    let index: usize = index_part.parse().ok()?;
    let value_start = rest.rfind('[')?;
    let value_end = rest.rfind(']')?;
    if value_end <= value_start {
        return None;
    }
    let value = rest[value_start + 1..value_end].to_owned();
    Some((index, value, kind_part.to_owned()))
}

fn p6spy_statement(line: &str) -> Option<String> {
    if !line.contains('|') {
        return None;
    }
    let segments: Vec<&str> = line.split('|').collect();
    let mut statement_at = None;
    for (index, segment) in segments.iter().enumerate() {
        let trimmed = segment.trim();
        // p6spy 3 的 segment 要么是 `statement`，要么带前缀 `took 1ms | statement`。
        if trimmed.eq_ignore_ascii_case("statement")
            || trimmed.eq_ignore_ascii_case(" sql")
            || trimmed.ends_with(" statement")
        {
            statement_at = Some(index);
        }
    }
    let index = statement_at?;
    let rest = segments[index + 1..].join("|");
    let rest = rest.trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn split_p6spy_params(rest: &str) -> (String, Option<String>) {
    if let Some((sql, params)) = rest.rsplit_once("| params:") {
        (sql.trim().to_owned(), Some(params.trim().to_owned()))
    } else if let Some((sql, params)) = rest.split_once("params:") {
        (sql.trim().to_owned(), Some(params.trim().to_owned()))
    } else {
        (rest.trim().to_owned(), None)
    }
}

fn finish_entry(
    preparing: String,
    params: Option<ParamInput>,
    format: &'static str,
) -> Result<ParsedStatement, Error> {
    let (executable_sql, parameter_text) = match params {
        Some(params) => {
            let display = match &params {
                ParamInput::MyBatis(text) | ParamInput::Literals(text) => text.clone(),
                ParamInput::Typed(pairs) => pairs
                    .iter()
                    .map(|(value, kind)| format!("{value}({kind})"))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            (render(&preparing, &params)?, display)
        }
        None if has_placeholder(&preparing) => {
            return Err(Error::Invalid(tr!(
                "SQL 含占位符但缺少参数日志（{} 个占位符）",
                "The SQL has placeholders but the log has no parameters ({} placeholders)",
                placeholder_positions(&preparing).len()
            )));
        }
        None => (preparing.clone(), String::new()),
    };
    Ok(ParsedStatement {
        preparing,
        parameters: parameter_text,
        executable_sql,
        format,
    })
}

fn render(sql: &str, params: &ParamInput) -> Result<String, Error> {
    let positions = placeholder_positions(sql);
    let values: Vec<String> = match params {
        ParamInput::MyBatis(text) => {
            let params = split_params(text)?;
            params
                .iter()
                .enumerate()
                .map(|(index, param)| {
                    format_param(param).map_err(|error| {
                        Error::Invalid(tr!(
                            "第 {} 个参数{error}",
                            "Parameter {}: {error}",
                            index + 1
                        ))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        ParamInput::Typed(pairs) => pairs
            .iter()
            .enumerate()
            .map(|(index, (raw, kind))| {
                format_typed(raw, kind).map_err(|error| {
                    Error::Invalid(tr!(
                        "第 {} 个参数{error}",
                        "Parameter {}: {error}",
                        index + 1
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        ParamInput::Literals(text) => split_literals(text)?
            .into_iter()
            .map(validate_literal)
            .collect::<Result<Vec<_>, _>>()?,
    };
    if values.len() != positions.len() {
        return Err(Error::Invalid(tr!(
            "参数数量不匹配：SQL 有 {} 个占位符，日志有 {} 个参数",
            "The SQL has {} placeholders but the log has {} parameters",
            positions.len(),
            values.len()
        )));
    }
    let mut out = String::new();
    let mut last = 0;
    for (position, value) in positions.iter().zip(values.iter()) {
        out.push_str(&sql[last..*position]);
        out.push_str(value);
        last = *position + 1;
    }
    out.push_str(&sql[last..]);
    Ok(out)
}

/// p6spy / Druid 的字面量列表：`[1, 'x', null]` 或 `1, 'x', null`。
fn split_literals(text: &str) -> Result<Vec<String>, Error> {
    let text = text.trim();
    let text = text
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(text)
        .trim();
    if text.is_empty() || text.eq_ignore_ascii_case("null") && text.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(expected) => {
                current.push(ch);
                if ch == expected {
                    if chars.peek() == Some(&expected) {
                        current.push(chars.next().unwrap());
                    } else {
                        quote = None;
                    }
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                ',' => {
                    out.push(current.trim().to_owned());
                    current.clear();
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_owned());
    }
    Ok(out)
}

/// 校验并规范化 SQL 字面量，拒绝无法确定的表达式避免拼出错误 SQL。
fn validate_literal(value: String) -> Result<String, Error> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return Ok("NULL".into());
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        return Ok(trimmed.to_ascii_uppercase());
    }
    if trimmed
        .chars()
        .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'))
        && trimmed.chars().any(|ch| ch.is_ascii_digit())
    {
        return Ok(trimmed.to_owned());
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return Ok(trimmed.to_owned());
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = trimmed[1..trimmed.len() - 1].replace('\'', "''");
        return Ok(format!("'{inner}'"));
    }
    Err(Error::Invalid(tr!(
        "无法识别的参数值：{trimmed}",
        "Unknown parameter value: {trimmed}"
    )))
}

fn has_placeholder(sql: &str) -> bool {
    !placeholder_positions(sql).is_empty()
}

/// JDBC 占位符只认字符串、标识符和注释之外的问号。
fn placeholder_positions(sql: &str) -> Vec<usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        Single,
        Double,
        Backtick,
        LineComment,
        BlockComment,
    }

    let mut positions = Vec::new();
    let mut state = State::Normal;
    let mut chars = sql.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match state {
            State::Normal => match ch {
                '\'' => state = State::Single,
                '"' => state = State::Double,
                '`' => state = State::Backtick,
                '-' if chars.peek().is_some_and(|(_, next)| *next == '-') => {
                    chars.next();
                    state = State::LineComment;
                }
                '/' if chars.peek().is_some_and(|(_, next)| *next == '*') => {
                    chars.next();
                    state = State::BlockComment;
                }
                '?' => positions.push(index),
                _ => {}
            },
            State::Single => {
                if ch == '\'' {
                    if chars.peek().is_some_and(|(_, next)| *next == '\'') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Double => {
                if ch == '"' {
                    if chars.peek().is_some_and(|(_, next)| *next == '"') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Backtick => {
                if ch == '`' {
                    if chars.peek().is_some_and(|(_, next)| *next == '`') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::LineComment => {
                if ch == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                if ch == '*' && chars.peek().is_some_and(|(_, next)| *next == '/') {
                    chars.next();
                    state = State::Normal;
                }
            }
        }
    }
    positions
}

/// 按 MyBatis 日志末尾的 `(Type)` 拆分参数，避免字符串里的逗号被误切断。
fn split_params(values: &str) -> Result<Vec<String>, Error> {
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut cursor = 0;
    while cursor < values.len() {
        let rest = &values[cursor..];
        if rest
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("null"))
            && (rest.len() == 4 || rest[4..].starts_with(','))
        {
            // 部分日志把 null 打印成不带类型后缀的单独值。
            out.push("null".into());
            cursor += 4;
            while let Some(ch) = values[cursor..].chars().next()
                && (ch == ',' || ch.is_whitespace())
            {
                cursor += ch.len_utf8();
            }
            continue;
        }
        let mut open = None;
        let mut close = None;
        let mut i = cursor;
        while i < values.len() {
            let ch = values[i..].chars().next().unwrap_or(' ');
            if ch == '(' {
                open = Some(i);
            } else if ch == ')'
                && let Some(open_at) = open.take()
            {
                let kind = values[open_at + 1..i].trim();
                let after = i + 1;
                let separated = after == values.len() || values[after..].starts_with(',');
                if separated && is_type_name(kind) {
                    close = Some(i);
                    break;
                }
            }
            i += ch.len_utf8();
        }
        let close = close.ok_or_else(|| {
            Error::Invalid(tr!(
                "无法解析参数类型：{}",
                "The parameter type could not be read: {}",
                values[cursor..].trim_end_matches(',')
            ))
        })?;
        out.push(values[cursor..=close].trim().to_owned());
        cursor = close + 1;
        while let Some(ch) = values[cursor..].chars().next()
            && (ch == ',' || ch.is_whitespace())
        {
            cursor += ch.len_utf8();
        }
    }
    Ok(out)
}

fn is_type_name(kind: &str) -> bool {
    let kind = kind.trim();
    if kind.ends_with("[]") {
        return true;
    }
    !kind.is_empty()
        && kind
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.' | '[' | ']'))
        && kind
            .rsplit('.')
            .next()
            .and_then(|name| name.chars().next())
            .is_some_and(char::is_uppercase)
}

fn format_param(value: &str) -> Result<String, Error> {
    if value.trim().eq_ignore_ascii_case("null") {
        return Ok("NULL".into());
    }
    let (raw, kind) = value
        .rsplit_once('(')
        .and_then(|(raw, kind)| kind.strip_suffix(')').map(|kind| (raw.trim(), kind.trim())))
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "无法解析参数类型：{value}",
                "The parameter type could not be read: {value}"
            ))
        })?;
    format_typed(raw, kind)
}

/// 按参数类型生成 SQL 字面量；不支持的类型直接报错而不是静默拼错。
pub fn format_typed(raw: &str, kind: &str) -> Result<String, Error> {
    let raw = raw.trim();
    let kind = kind.trim();
    if raw.eq_ignore_ascii_case("null") {
        return Ok("NULL".into());
    }
    if kind.ends_with("[]") || matches!(kind, "Blob" | "Clob" | "NClob" | "byte[]") {
        return Err(Error::Invalid(tr!(
            "（{kind}）为二进制/大文本参数，暂不支持还原",
            "{kind} is binary or large text and cannot be restored"
        )));
    }
    let simple = kind.rsplit('.').next().unwrap_or(kind);
    if simple == "Boolean" || simple == "boolean" {
        return match raw {
            "true" | "false" => Ok(raw.to_ascii_uppercase()),
            _ => Err(Error::Invalid(tr!(
                "无效布尔参数：{raw}",
                "Not a boolean: {raw}"
            ))),
        };
    }
    if matches!(
        simple,
        "Integer"
            | "int"
            | "Long"
            | "long"
            | "Short"
            | "short"
            | "Byte"
            | "byte"
            | "Double"
            | "double"
            | "Float"
            | "float"
            | "BigDecimal"
            | "BigInteger"
            | "Number"
            | "BIGINT"
            | "INTEGER"
            | "INT"
            | "SMALLINT"
            | "TINYINT"
            | "DECIMAL"
            | "NUMERIC"
            | "DOUBLE"
            | "FLOAT"
            | "REAL"
    ) {
        let numeric = raw
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'));
        if !numeric || !raw.chars().any(|ch| ch.is_ascii_digit()) {
            return Err(Error::Invalid(tr!(
                "无效数值参数：{raw}",
                "Not a number: {raw}"
            )));
        }
        return Ok(raw.to_owned());
    }
    let value = if matches!(simple, "LocalDateTime" | "OffsetDateTime" | "ZonedDateTime")
        && raw.len() >= 16
        && raw.as_bytes().get(10) == Some(&b'T')
    {
        // MyBatis 常把 LocalDateTime 打成 ISO 格式，SQL 里用空格分隔日期与时间。
        raw.replacen('T', " ", 1)
    } else {
        raw.to_owned()
    };
    Ok(format!("'{}'", value.replace('\'', "''")))
}

/// 忽略表按 FROM/JOIN/UPDATE/INTO 后的主表名匹配，避免只在整条 SQL 里做模糊包含。
pub fn references_ignored_table(sql: &str, ignored: &[String]) -> bool {
    if ignored.is_empty() {
        return false;
    }
    let ignored: Vec<String> = ignored
        .iter()
        .map(|name| {
            name.trim()
                .trim_matches('"')
                .trim_matches('`')
                .to_ascii_lowercase()
        })
        .filter(|name| !name.is_empty())
        .collect();
    let mut state = ScanState::Normal;
    let mut want_table = false;
    let mut word = String::new();
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        match state {
            ScanState::Normal => {
                if ch == '\'' {
                    state = ScanState::Single;
                } else if ch == '"' {
                    state = ScanState::Double;
                } else if ch == '`' {
                    state = ScanState::Backtick;
                } else if ch == '-' && chars.peek() == Some(&'-') {
                    chars.next();
                    state = ScanState::LineComment;
                } else if ch == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    state = ScanState::BlockComment;
                } else if ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.') {
                    word.push(ch);
                } else if !word.is_empty() {
                    if take_table_token(&word, &mut want_table, &ignored) {
                        return true;
                    }
                    word.clear();
                }
            }
            ScanState::Single => {
                if ch == '\'' {
                    state = ScanState::Normal;
                }
            }
            ScanState::Double => {
                if ch == '"' {
                    state = ScanState::Normal;
                }
            }
            ScanState::Backtick => {
                if ch == '`' {
                    state = ScanState::Normal;
                }
            }
            ScanState::LineComment => {
                if ch == '\n' {
                    state = ScanState::Normal;
                }
            }
            ScanState::BlockComment => {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    state = ScanState::Normal;
                }
            }
        }
    }
    !word.is_empty() && take_table_token(&word, &mut want_table, &ignored)
}

#[derive(Clone, Copy)]
enum ScanState {
    Normal,
    Single,
    Double,
    Backtick,
    LineComment,
    BlockComment,
}

fn take_table_token(word: &str, want_table: &mut bool, ignored: &[String]) -> bool {
    let token = word.trim_matches('.').to_ascii_lowercase();
    if matches!(token.as_str(), "from" | "join" | "update" | "into") {
        *want_table = true;
        return false;
    }
    if !*want_table {
        return false;
    }
    *want_table = false;
    let table = token.rsplit('.').next().unwrap_or(&token);
    ignored.iter().any(|name| name == &token || name == table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_mybatis_batch_and_isolates_bad_entry() {
        let log = concat!(
            "==>  Preparing: SELECT * FROM t_user WHERE name = ? AND age > ?\n",
            "==> Parameters: alice(String), 18(Integer)\n",
            "==>  Preparing: UPDATE t_user SET name = ? WHERE id = ?\n",
            "==> Parameters: only_one(String)\n",
            "==>  Preparing: SELECT COUNT(*) FROM t_user\n",
        );
        let outcome = parse_entries_detailed(log).unwrap();
        assert_eq!(outcome.entries.len(), 2);
        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].contains("第 2 条"));
        assert_eq!(
            outcome.entries[0].executable_sql,
            "SELECT * FROM t_user WHERE name = 'alice' AND age > 18"
        );
        assert_eq!(
            outcome.entries[1].executable_sql,
            "SELECT COUNT(*) FROM t_user"
        );
        assert_eq!(outcome.entries[0].format, "mybatis");
    }

    #[test]
    fn quotes_local_datetime_and_null_by_type() {
        assert_eq!(
            format_typed("2026-09-29T09:51:43", "LocalDateTime").unwrap(),
            "'2026-09-29 09:51:43'"
        );
        assert_eq!(format_typed("null", "String").unwrap(), "NULL");
        assert!(format_typed("abc", "Long").is_err());
    }

    #[test]
    fn restores_hibernate_binding_parameters() {
        let log = concat!(
            "Hibernate: select * from t_order where id = ? and status = ?\n",
            "binding parameter [1] as [BIGINT] - [42]\n",
            "binding parameter [2] as [VARCHAR] - [PAID]\n",
        );
        let entries = parse_entries(log).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "select * from t_order where id = 42 and status = 'PAID'"
        );
        assert_eq!(entries[0].format, "hibernate");
    }

    #[test]
    fn restores_p6spy_and_druid_formats() {
        let p6 = "#123 | took 1ms | statement | connection 0| url jdbc:mysql://localhost/db | SELECT * FROM t WHERE id = ? AND role = ? | params: 1, 'adm'\n";
        let entries = parse_entries(p6).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "SELECT * FROM t WHERE id = 1 AND role = 'adm'"
        );
        assert_eq!(entries[0].format, "p6spy");

        let druid = concat!(
            "{conn-1, pstmt-1} executed sql : SELECT * FROM t WHERE name = ?\n",
            "{conn-1, pstmt-1} parameters : ['bob']\n",
        );
        let entries = parse_entries(druid).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "SELECT * FROM t WHERE name = 'bob'"
        );
        assert_eq!(entries[0].format, "druid");
    }
}
