//! 将 MyBatis JDBC 日志还原为可阅读的 SQL；不执行查询。
use openidea_plugin::{Error, host};

#[derive(Clone, Debug)]
pub struct ParsedStatement {
    pub preparing: String,
    pub parameters: String,
    pub executable_sql: String,
}

pub fn convert_clipboard() -> Result<String, Error> {
    let content = host::read_clipboard()
        .map_err(|_| {
            Error::Invalid(
                "未授权读取剪贴板：请在 设置 → 插件 → MyBatisX-R → 权限 中允许 clipboard.read"
                    .into(),
            )
        })?
        .text
        .ok_or_else(|| Error::Invalid("剪贴板没有文本".into()))?;
    let sql = convert(&content)?;
    // 还原结果本身有价值，剪贴板写权限缺失时用对话框展示，避免整条命令失败。
    if host::copy_to_clipboard(&sql).is_ok() {
        return Ok(sql);
    }
    host::input_multiline(
        "MyBatisX-R SQL 日志还原（未授权写入剪贴板，可手动复制）",
        Some(&sql),
    )?;
    Ok("已还原 SQL；剪贴板未授权，未自动复制".into())
}

pub fn convert(log: &str) -> Result<String, Error> {
    let entries = parse_entries(log)?;
    Ok(entries
        .into_iter()
        .map(|entry| entry.executable_sql)
        .collect::<Vec<_>>()
        .join(";\n"))
}

/// 保留每条 Preparing/Parameters 的原始内容，供面板逐条展示和复制。
pub fn parse_entries(log: &str) -> Result<Vec<ParsedStatement>, Error> {
    let mut entries = Vec::new();
    let mut pending: Option<(String, Option<String>)> = None;
    for line in log.lines() {
        if let Some((_, sql)) = line.split_once("Preparing:") {
            if let Some((previous, parameters)) = pending.take() {
                entries.push(finish_entry(previous, parameters)?);
            }
            pending = Some((sql.trim().to_owned(), None));
        } else if let Some((_, values)) = line.split_once("Parameters:")
            && let Some((_, parameters)) = pending.as_mut()
        {
            *parameters = Some(values.trim().to_owned());
        }
    }
    if let Some((sql, parameters)) = pending {
        entries.push(finish_entry(sql, parameters)?);
    }
    if entries.is_empty() {
        return Err(Error::Invalid("没有找到 Preparing/Parameters 日志".into()));
    }
    Ok(entries)
}

fn finish_entry(preparing: String, parameters: Option<String>) -> Result<ParsedStatement, Error> {
    let executable_sql = match parameters.as_deref() {
        Some(values) => render(&preparing, values)?,
        None if has_placeholder(&preparing) => {
            return Err(Error::Invalid(
                "缺少 Parameters 日志，无法安全还原占位符".into(),
            ));
        }
        None => preparing.clone(),
    };
    Ok(ParsedStatement {
        preparing,
        parameters: parameters.unwrap_or_default(),
        executable_sql,
    })
}

fn render(sql: &str, values: &str) -> Result<String, Error> {
    let params = split_params(values)?;
    let positions = placeholder_positions(sql);
    if params.len() < positions.len() {
        return Err(Error::Invalid("日志参数少于 SQL 占位符".into()));
    }
    if params.len() > positions.len() {
        return Err(Error::Invalid("日志参数多于 SQL 占位符".into()));
    }
    let mut out = String::new();
    let mut last = 0;
    for (position, param) in positions.iter().zip(params.iter()) {
        out.push_str(&sql[last..*position]);
        out.push_str(&format_param(param)?);
        last = *position + 1;
    }
    out.push_str(&sql[last..]);
    Ok(out)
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
            Error::Invalid(format!(
                "无法解析参数类型：{}",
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
        .ok_or_else(|| Error::Invalid(format!("无法解析参数类型：{value}")))?;
    if raw.eq_ignore_ascii_case("null") {
        return Ok("NULL".into());
    }
    if kind.ends_with("[]") || matches!(kind, "Blob" | "Clob" | "NClob" | "byte[]") {
        return Err(Error::Invalid(format!("暂不支持二进制参数：{value}")));
    }
    if kind == "Boolean" {
        return match raw {
            "true" => Ok("TRUE".into()),
            "false" => Ok("FALSE".into()),
            _ => Err(Error::Invalid(format!("无效布尔参数：{value}"))),
        };
    }
    if matches!(
        kind,
        "Integer" | "Long" | "Short" | "Byte" | "Double" | "Float" | "BigDecimal" | "BigInteger"
    ) {
        if raw.parse::<f64>().is_err() || !raw.chars().any(|ch| ch.is_ascii_digit()) {
            return Err(Error::Invalid(format!("无效数值参数：{value}")));
        }
        return Ok(raw.to_owned());
    }
    Ok(format!("'{}'", raw.replace('\'', "''")))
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
