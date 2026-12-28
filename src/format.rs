//! MyBatis SQL 格式化：只调整关键字大小写与缩进，`#{}`、字符串、带引号的标识符和注释一律不动。

/// 一个字节属于哪一类内容。
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    /// 字符串、带引号的标识符、`#{…}`。
    Literal,
    Comment,
}

pub fn format_sql(sql: &str) -> String {
    let mut out = format_range(sql, 0, sql.len());
    if sql.ends_with('\n') && !out.is_empty() {
        out.push_str(newline_of(sql));
    }
    out
}

/// 格式化 `text` 的一段。引号和注释从全文开头认起，选区从字符串中间开始也不会改到里面的内容。
/// 首尾的空白不包含在结果里。
pub fn format_range(text: &str, start: usize, end: usize) -> String {
    let upper = uppercase_sql(text);
    let kinds = kinds(text);
    let kept = |at: usize| kinds.get(at).is_some_and(|kind| *kind != Kind::Code);
    let newline = newline_of(text);
    let mut out = String::new();
    // 每个还没闭合的左括号所在的那一行缩进几层。
    let mut open: Vec<usize> = Vec::new();
    // 正在写一条查询：它从第二行起都缩进一层。
    let mut query = false;
    // 原文里各条语句最靠左的位置。
    let mut margin = usize::MAX;
    let mut at = start;
    // 上一行的换行在字符串或注释里面时，这一行开头的空白属于它的内容。
    let mut inside = start > 0 && kept(start) && kept(start - 1);
    for raw in upper[start..end].split_inclusive('\n') {
        let (from, to) = (at, at + raw.trim_end_matches(['\r', '\n']).len());
        at += raw.len();
        let continues = raw.ends_with('\n') && kept(at - 1);
        let continued = std::mem::replace(&mut inside, continues);
        let mut line = &upper[from..to];
        if !continues {
            line = line.trim_end();
        }
        if !continued && line.is_empty() {
            // 没写分号的查询靠空行分开。
            query &= !open.is_empty();
            if !out.is_empty() && !out.ends_with(&newline.repeat(2)) {
                out.push_str(newline);
            }
            continue;
        }
        // 只看代码部分：字符串里的括号、行尾的注释不影响缩进。
        let code: String = upper[from..to]
            .char_indices()
            .map(|(i, ch)| match kinds[from + i] {
                Kind::Code => ch.to_ascii_uppercase(),
                Kind::Literal => '\'',
                Kind::Comment => ' ',
            })
            .collect();
        // SQL Server 的 GO、Oracle 的 `/` 单独占一行，和分号一样结束语句。
        let code = match code.trim() {
            "GO" | "/" => ";",
            code => code,
        };
        // 接在跨行的注释或字符串后面的内容，看不出它在哪一列，不当作一行的开头。
        let first = if continued {
            ""
        } else {
            code.split(|c: char| !is_word(c)).next().unwrap_or_default()
        };
        let mut indented = false;
        if open.is_empty() && !continued {
            let column = line.len() - line.trim_start().len();
            indented = column > margin;
            if !code.is_empty() {
                margin = margin.min(column);
            }
            // 前一条查询没写分号，这一条顶格写，也是新的语句。
            query &= indented || !STATEMENTS.contains(&first);
        }
        let closing = code.len() - code.trim_start_matches(')').len();
        let level = if code.starts_with(';') {
            0
        } else if closing > 0 && !open.is_empty() {
            // 右括号和左括号所在的那一行对齐。
            open[open.len().saturating_sub(closing)]
        } else if let Some(level) = open.last() {
            level + 1
        } else {
            // 别的语句看不出哪几行是续行、哪几行在存储过程里面，照原来有没有缩进。
            usize::from(query || indented)
        };
        if !continued {
            out.push_str(&"    ".repeat(level));
            line = line.trim_start();
        }
        out.push_str(line);
        out.push_str(newline);
        query |= open.is_empty() && CLAUSES.contains(&first);
        for ch in code.chars() {
            match ch {
                '(' => open.push(level),
                ')' => {
                    open.pop();
                }
                ';' => {
                    open.clear();
                    query = false;
                }
                _ => {}
            }
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// 顶格写时开始新的语句。
const STATEMENTS: &[&str] = &[
    "SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "CREATE", "ALTER", "DROP", "SET", "EXEC",
    "DECLARE", "BEGIN", "END",
];

/// 查询的各个子句。
const CLAUSES: &[&str] = &[
    "SELECT", "FROM", "WHERE", "GROUP", "ORDER", "HAVING", "UNION",
];

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// 只把关键字改成大写，长度不变；换行、缩进和其他内容都不动。
pub fn uppercase_sql(sql: &str) -> String {
    let kinds = kinds(sql);
    let mut out = sql.to_owned();
    // 相邻的代码字符组成单词。
    let mut words: Vec<(usize, usize)> = Vec::new();
    for (at, ch) in sql.char_indices() {
        if kinds[at] != Kind::Code || !is_word(ch) {
            continue;
        }
        let end = at + ch.len_utf8();
        match words.last_mut() {
            Some(last) if last.1 == at => last.1 = end,
            _ => words.push((at, end)),
        }
    }
    let mut previous = (0, 0);
    let mut cases = 0usize;
    for (start, end) in words {
        let word = &sql[start..end];
        let lower = word.to_ascii_lowercase();
        let (from, to) = std::mem::replace(&mut previous, (start, end));
        let after_as = sql[from..to].eq_ignore_ascii_case("as")
            && (to..start).all(|i| kinds[i] == Kind::Comment || sql.as_bytes()[i] <= b' ')
            && !matches!(&*lower, "select" | "with");
        // `t.order` 里的是列名，`as count` 里的是别名：大小写会变成结果里的字段名。
        if after_as || sql[..start].ends_with('.') || sql[end..].starts_with('.') {
            continue;
        }
        let next = sql[end..].trim_start().chars().next();
        let keyword = match &*lower {
            // 这几个不是保留字，常被用作列名，看后面的内容才知道是不是语法。
            "count" | "sum" | "avg" | "max" | "min" => next == Some('('),
            "offset" => next.is_some_and(|c| c.is_ascii_digit() || "#$?:@(".contains(c)),
            "case" => {
                cases += 1;
                true
            }
            "end" => {
                let open = cases > 0;
                cases = cases.saturating_sub(1);
                open
            }
            _ => KEYWORDS.contains(&&*lower),
        };
        if keyword {
            out.replace_range(start..end, &word.to_ascii_uppercase());
        }
    }
    out
}

const KEYWORDS: &[&str] = &[
    "select", "from", "where", "and", "or", "insert", "into", "values", "update", "set", "delete",
    "join", "left", "right", "inner", "outer", "on", "group", "by", "order", "having", "limit",
    "as", "distinct", "when", "then", "else", "is", "not", "null", "in", "like", "between",
    "exists", "union", "all",
];

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// 每个字节的类别。反斜杠在 MySQL 里是转义、在别的数据库里不是，看不出是哪种，
/// 所以两种读法里只要有一种认为不是代码，就不动它。
fn kinds(sql: &str) -> Vec<Kind> {
    let mut out = scan(sql, false);
    if sql.contains('\\') {
        for (kind, other) in out.iter_mut().zip(scan(sql, true)) {
            if *kind == Kind::Code {
                *kind = other;
            }
        }
    }
    out
}

fn scan(sql: &str, backslash: bool) -> Vec<Kind> {
    let mut out = vec![Kind::Code; sql.len()];
    let mut at = 0;
    while let Some(ch) = sql[at..].chars().next() {
        let rest = &sql[at..];
        let until = |from: usize, close: &str| {
            rest[from..]
                .find(close)
                .map_or(rest.len(), |i| from + i + close.len())
        };
        // 用到时才找：每个字符都找一遍的话，一行几百 KB 要几十秒。
        let line_end = || rest.find(['\r', '\n']).unwrap_or(rest.len());
        let (len, kind) = match ch {
            '#' | '$' if rest[1..].starts_with('{') => (until(2, "}"), Kind::Literal),
            '\'' | '"' | '`' => (quoted_len(rest, ch, backslash), Kind::Literal),
            '[' => (until(1, "]"), Kind::Literal),
            '$' if !sql[..at].ends_with(is_word) => match dollar_tag(rest) {
                Some(tag) => (until(tag.len(), tag), Kind::Literal),
                None => (1, Kind::Code),
            },
            '-' if rest.starts_with("--") => (line_end(), Kind::Comment),
            '/' if rest.starts_with("/*") => (until(2, "*/"), Kind::Comment),
            // MySQL 的 `#` 注释；PostgreSQL 的 `#>`、`#-` 是运算符。
            '#' if !rest[1..].starts_with(['>', '-']) => (line_end(), Kind::Comment),
            _ => (ch.len_utf8(), Kind::Code),
        };
        out[at..at + len].fill(kind);
        at += len;
    }
    out
}

/// 从引号开始到配对的引号为止；没有配对时一直到结尾。
fn quoted_len(rest: &str, quote: char, backslash: bool) -> usize {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((at, ch)) = chars.next() {
        if ch == '\\' && backslash && quote != '`' {
            chars.next();
        } else if ch == quote && chars.next_if(|(_, next)| *next == quote).is_none() {
            return at + 1;
        }
    }
    rest.len()
}

/// PostgreSQL 的 `$$` 或 `$tag$`。
fn dollar_tag(rest: &str) -> Option<&str> {
    let close = rest[1..].find('$')? + 1;
    rest[1..close]
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then(|| &rest[..=close])
}
