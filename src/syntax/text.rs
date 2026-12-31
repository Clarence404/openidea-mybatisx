//! 文本与坐标工具：插件内部用字节区间解析，对外统一转成 LSP 风格的行列。
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Position, Range};

/// 字节区间转编辑器 Range。
///
/// 每次都从文件头数行号；一次调用里要换算很多位置时用 [`Lines`]。
pub fn range(text: &str, start: usize, end: usize) -> Range {
    Range::new(
        position(text, boundary(text, start)),
        position(text, boundary(text, end)),
    )
}

/// 算错的偏移可能落在中文字符中间；退到字符边界，宁可偏一点也不能让插件崩溃。
fn boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// 每行的起点。大文件里有几千个位置要换算，逐个从头数会超过编辑器 50 毫秒的限制。
pub struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str) -> Self {
        let next = text.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            text,
            starts: std::iter::once(0).chain(next).collect(),
        }
    }

    /// 与 [`range`] 结果相同。
    pub fn range(&self, start: usize, end: usize) -> Range {
        Range::new(self.position(start), self.position(end))
    }

    fn position(&self, at: usize) -> Position {
        let at = boundary(self.text, at);
        let line = self.starts.partition_point(|&start| start <= at) - 1;
        let character = self.text[self.starts[line]..at].encode_utf16().count();
        Position::new(line as u32, character as u32)
    }
}

/// 光标位置转字节偏移。
pub fn byte_at(text: &str, pos: Position) -> Option<usize> {
    offset(text, pos)
}

/// 光标所在的标识符区间（含 Java/XML 常见字符）。
pub fn word_span(text: &str, byte: usize) -> Option<(usize, usize)> {
    if byte > text.len() {
        return None;
    }
    let mut start = byte;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if !is_word_char(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    let mut end = byte;
    while end < text.len() {
        let ch = text[end..].chars().next()?;
        if !is_word_char(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    (start < end).then_some((start, end))
}

pub fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$' || ch == '-' || ch == '.'
}

pub fn line_bounds(text: &str, byte: usize) -> (usize, usize) {
    let byte = byte.min(text.len());
    let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
    (start, end)
}

pub fn line_of(text: &str, byte: usize) -> u32 {
    text[..byte.min(text.len())].matches('\n').count() as u32
}

pub fn camel_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev_lower = false;
    for ch in name.chars() {
        if ch.is_uppercase() && prev_lower {
            out.push('_');
        }
        out.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_lowercase() || ch.is_ascii_digit();
    }
    out
}

pub fn snake_to_camel(name: &str, upper_first: bool) -> String {
    // 数据库常返回大写蛇形列名；先归一化，避免生成 PATROLITEMID 这类字段名。
    let separated = name.contains('_') || name.contains('-');
    let all_upper = !name.chars().any(|ch| ch.is_lowercase());
    let normalized = if separated || all_upper {
        name.to_lowercase()
    } else {
        name.to_owned()
    };
    let mut out = String::with_capacity(normalized.len());
    let mut upper = upper_first;
    for ch in normalized.chars() {
        if ch == '_' || ch == '-' {
            upper = true;
            continue;
        }
        if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// 把列名/字段名按非字母数字与驼峰边界切词，再拼成小驼峰或大驼峰。
pub fn to_camel_case(text: &str, upper_first: bool) -> String {
    let mut words = Vec::new();
    for chunk in text.split(|ch: char| !ch.is_alphanumeric()) {
        if chunk.is_empty() {
            continue;
        }
        let mut current = String::new();
        let mut prev_lower_or_digit = false;
        for ch in chunk.chars() {
            if ch.is_uppercase() && prev_lower_or_digit && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            current.extend(ch.to_lowercase());
            prev_lower_or_digit = !ch.is_uppercase();
        }
        if !current.is_empty() {
            words.push(current);
        }
    }
    let mut out = String::new();
    for (index, word) in words.iter().enumerate() {
        if index == 0 && !upper_first {
            out.push_str(word);
        } else {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_uppercase());
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

/// 把 Java 注释和字符串内容替换为空格，保持字节长度不变，便于结构扫描。
pub fn mask_java(text: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        LineComment,
        BlockComment,
        String,
        Char,
        TextBlock,
    }
    let mut out = String::with_capacity(text.len());
    let mut state = State::Normal;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match state {
            State::Normal => {
                if ch == '/' && chars.peek().is_some_and(|(_, c)| *c == '/') {
                    out.push(' ');
                    out.push(' ');
                    chars.next();
                    state = State::LineComment;
                } else if ch == '/' && chars.peek().is_some_and(|(_, c)| *c == '*') {
                    out.push(' ');
                    out.push(' ');
                    chars.next();
                    state = State::BlockComment;
                } else if ch == '"' {
                    // 文本块以三个引号开头；用两引号判断会把空字符串误判成文本块。
                    if text[index..].starts_with("\"\"\"") {
                        out.push_str("   ");
                        chars.next();
                        chars.next();
                        state = State::TextBlock;
                    } else {
                        out.push(' ');
                        state = State::String;
                    }
                } else if ch == '\'' {
                    out.push(' ');
                    state = State::Char;
                } else {
                    out.push(ch);
                }
            }
            State::LineComment => {
                if ch == '\n' {
                    out.push('\n');
                    state = State::Normal;
                } else {
                    push_spaces(&mut out, ch);
                }
            }
            State::BlockComment => {
                if ch == '*' && chars.peek().is_some_and(|(_, c)| *c == '/') {
                    out.push(' ');
                    out.push(' ');
                    chars.next();
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    push_spaces(&mut out, ch);
                }
            }
            State::String => {
                if ch == '\\' {
                    out.push(' ');
                    if let Some((_, next)) = chars.next() {
                        push_spaces(&mut out, next);
                    }
                } else if ch == '"' {
                    out.push(' ');
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    push_spaces(&mut out, ch);
                }
            }
            State::Char => {
                if ch == '\\' {
                    out.push(' ');
                    if let Some((_, next)) = chars.next() {
                        push_spaces(&mut out, next);
                    }
                } else if ch == '\'' {
                    out.push(' ');
                    state = State::Normal;
                } else {
                    push_spaces(&mut out, ch);
                }
            }
            State::TextBlock => {
                if ch == '\\' && chars.peek().is_some_and(|(_, c)| *c == '"') {
                    // `\"""` 是内容，不是结尾。
                    out.push_str("  ");
                    chars.next();
                } else if ch == '"' && text[index..].starts_with("\"\"\"") {
                    out.push_str("   ");
                    chars.next();
                    chars.next();
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    push_spaces(&mut out, ch);
                }
            }
        }
    }
    // 遮蔽必须与原文等长，否则后续按字节定位会错位到多字节字符中间。
    debug_assert_eq!(out.len(), text.len(), "masking must keep the length");
    out
}

fn push_spaces(out: &mut String, ch: char) {
    for _ in 0..ch.len_utf8() {
        out.push(' ');
    }
}

pub fn find_matching(masked: &str, open: usize, open_ch: char, close_ch: char) -> Option<usize> {
    let mut depth = 0i32;
    for (i, ch) in masked[open..].char_indices() {
        if ch == open_ch {
            depth += 1;
        } else if ch == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(open + i);
            }
        }
    }
    None
}

/// 最后一个满足条件的字符之后的位置，没有时为 0。分隔符可能是全角标点，不能按一个字节跳过。
pub fn after_last(text: &str, matches: impl Fn(char) -> bool) -> usize {
    text.char_indices()
        .rev()
        .find(|&(_, c)| matches(c))
        .map_or(0, |(i, c)| i + c.len_utf8())
}

pub fn skip_ws(text: &str, mut i: usize) -> usize {
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap_or(' ');
        if !ch.is_whitespace() {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

pub fn parse_ident(text: &str, i: usize) -> (String, usize) {
    let mut end = i;
    while end < text.len() {
        let ch = text[end..].chars().next().unwrap_or(' ');
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    (text[i..end].to_owned(), end)
}

pub fn qualified_ident(text: &str, i: usize) -> (String, usize) {
    let mut end = i;
    loop {
        let (_, next) = parse_ident(text, end);
        if next == end {
            break;
        }
        end = next;
        if text[end..].starts_with('.') {
            end += 1;
        } else {
            break;
        }
    }
    (text[i..end].trim_end_matches('.').to_owned(), end)
}

/// 取光标所在的 Java 标识符区间（`text::word_span` 会把 `.` 当作单词字符，不适用于成员调用）。
pub fn ident_span(text: &str, byte: usize) -> Option<(usize, usize)> {
    if byte > text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let ident = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    let mut start = byte;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if ident(ch) {
            start -= ch.len_utf8();
        } else {
            break;
        }
    }
    let mut end = byte;
    while end < text.len() {
        let ch = text[end..].chars().next()?;
        if ident(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_table_gives_the_same_ranges() {
        let text = "a\r\n中文😀b\n\n  x = '，';\n";
        let lines = Lines::new(text);
        for start in 0..=text.len() + 2 {
            for end in start..=text.len() + 2 {
                assert_eq!(lines.range(start, end), range(text, start, end));
            }
        }
        assert_eq!(Lines::new("").range(0, 0), range("", 0, 0));
    }

    #[test]
    fn masks_comments_and_strings_without_moving_offsets() {
        let src = "class A { // x\n String s = \"hi\"; }";
        let masked = mask_java(src);
        assert_eq!(masked.len(), src.len());
        assert!(masked.contains("class A"));
        assert!(!masked.contains("hi"));
    }

    #[test]
    fn mask_keeps_byte_length_with_multibyte_chars() {
        // 遮蔽结果必须与原文等长，否则按字节定位会错位到多字节字符中间。
        let src = "// 中文注释\r\npublic class A { String s = \"值\"; }\r\n";
        assert_eq!(mask_java(src).len(), src.len());
    }

    #[test]
    fn mask_handles_empty_string_without_treating_it_as_text_block() {
        // 空字符串曾被误判为文本块，导致字节偏移错位。
        let src = "String a = \"\"; String b = \"x\";";
        let masked = mask_java(src);
        assert_eq!(masked.len(), src.len());
        assert!(masked.starts_with("String a = "));
    }

    #[test]
    fn mask_handles_text_block() {
        let src = "String a = \"\"\"\n  内容\n  \"\"\";";
        assert_eq!(mask_java(src).len(), src.len());
        let src = "String a = \"\"\"\n  x \\\"\"\" y\n  \"\"\"; int b;";
        assert!(mask_java(src).ends_with("; int b;"));
        assert!(!mask_java(src).contains('y'));
    }

    #[test]
    fn converts_names() {
        assert_eq!(camel_to_snake("userName"), "user_name");
        assert_eq!(snake_to_camel("user_name", true), "UserName");
        assert_eq!(snake_to_camel("user_name", false), "userName");
    }

    #[test]
    fn converts_selection_to_camel_case() {
        assert_eq!(to_camel_case("PARENT_DEPID", false), "parentDepid");
        assert_eq!(to_camel_case("PARENT_DEPID", true), "ParentDepid");
        assert_eq!(to_camel_case("user_id", false), "userId");
        assert_eq!(to_camel_case("user_id", true), "UserId");
    }
}
