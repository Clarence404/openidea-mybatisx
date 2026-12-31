//! 配置文件的格式：properties、TOML、YAML 都变成“键 → 值”。
use std::collections::BTreeMap;

/// 解析 Java properties 的键值：键和值之间是 `=`、`:` 或空白，反斜杠转义，行尾的反斜杠接下一行。
pub fn parse_properties(text: &str) -> BTreeMap<String, String> {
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

pub fn unescape_property(text: &str) -> String {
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
pub fn parse_toml(text: &str) -> BTreeMap<String, String> {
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
pub fn parse_yaml_documents(text: &str) -> Vec<BTreeMap<String, String>> {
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
pub fn parse_yaml_document(lines: &[&str]) -> BTreeMap<String, String> {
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
pub fn yaml_item(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
}

/// 一个值去掉注释和引号之后的样子；`|`、`>` 表示写在后面几行，返回 `None`。
pub fn yaml_scalar(text: &str) -> Option<String> {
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

pub fn split_yaml_key_value(line: &str) -> Option<(&str, &str)> {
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

pub fn strip_comment_outside_quotes(value: &str, require_whitespace: bool) -> &str {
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

pub fn unquote_yaml_scalar(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return unescape_double_quoted(&value[1..value.len() - 1]);
    }
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        return value[1..value.len() - 1].replace("''", "'");
    }
    value.to_owned()
}

pub fn unescape_double_quoted(text: &str) -> String {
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

#[cfg(test)]
#[path = "formats_tests.rs"]
mod tests;
