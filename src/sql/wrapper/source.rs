//! 在 Java 源码里找 Wrapper：声明、调用、所在的代码块。
use crate::syntax::text::{find_matching, mask_java, skip_ws};

/// Java 标识符字符（不含 `.`；`text::is_word_char` 把点也当作单词字符）。
pub fn ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// 前一个字符是标识符或成员访问点时，说明当前单词只是更长单词/成员的一部分。
pub fn joined_before(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_some_and(|ch| ident_char(ch) || ch == '.')
}

/// `word` 在 `[from, to)` 里作为完整单词出现的位置。
pub fn words<'a>(
    masked: &'a str,
    word: &'a str,
    from: usize,
    to: usize,
) -> impl Iterator<Item = usize> + 'a {
    masked[from..to.max(from)]
        .match_indices(word)
        .map(move |(offset, _)| from + offset)
        .filter(move |&at| {
            !joined_before(masked, at) && !masked[at + word.len()..].starts_with(ident_char)
        })
}

/// 支持的 Wrapper 类型与默认动作。
pub const WRAPPER_TYPES: &[(&str, &str)] = &[
    ("LambdaQueryWrapper", "select"),
    ("QueryWrapper", "select"),
    ("LambdaUpdateWrapper", "update"),
    ("UpdateWrapper", "update"),
];

/// Wrapper 自己的方法。链式查询遇到 `list()`、`stream()` 这类别的方法就到头了。
pub const WRAPPER_METHODS: &[&str] = &[
    "eq",
    "ne",
    "gt",
    "ge",
    "lt",
    "le",
    "eqOrIsNull",
    "like",
    "notLike",
    "likeLeft",
    "likeRight",
    "notLikeLeft",
    "notLikeRight",
    "between",
    "notBetween",
    "in",
    "notIn",
    "isNull",
    "isNotNull",
    "eqSql",
    "gtSql",
    "geSql",
    "ltSql",
    "leSql",
    "inSql",
    "notInSql",
    "apply",
    "exists",
    "notExists",
    "or",
    "and",
    "nested",
    "not",
    "func",
    "allEq",
    "set",
    "setSql",
    "setIncrBy",
    "setDecrBy",
    "select",
    "distinct",
    "groupBy",
    "having",
    "orderByAsc",
    "orderByDesc",
    "orderBy",
    "last",
    "first",
    "comment",
    "lambda",
    "getWrapper",
    "setEntity",
    "setEntityClass",
    "clone",
    "clear",
];

/// 一次方法调用；参数是源码里的区间，去注释前后位置相同。
pub struct RawCall {
    pub method: String,
    pub args: Vec<(usize, usize)>,
    pub start: usize,
}

/// Wrapper 最后交给的方法，如 `selectList(w)`、`lambdaQuery()….list()`。
pub struct Consumer {
    pub method: String,
    pub kind: &'static str,
    /// 更新时一起传进来的实体，它的字段也会写进 SET。
    pub entity: Option<String>,
}

/// 去掉参数旁边的注释；字符串里的 `//` 不是注释。
pub fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let len = match ch {
            '"' | '\'' => {
                let mut escaped = false;
                let close = rest.char_indices().skip(1).find(|&(_, c)| {
                    let end = c == ch && !escaped;
                    escaped = c == '\\' && !escaped;
                    end
                });
                close.map_or(rest.len(), |(at, _)| at + 1)
            }
            _ if rest.starts_with("//") => {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
                continue;
            }
            _ if rest.starts_with("/*") => {
                rest = rest.split_once("*/").map_or("", |(_, tail)| tail);
                continue;
            }
            _ => ch.len_utf8(),
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

/// `User::getName` 的 `User`；`StringUtils::isNotBlank` 之类不是取字段。
pub fn method_owner(arg: &str) -> Option<String> {
    arg.match_indices("::").find_map(|(at, _)| {
        let owner = arg[..at].rsplit(|c: char| !ident_char(c)).next()?;
        (owner.starts_with(char::is_uppercase)
            && !owner.ends_with("Utils")
            && !matches!(owner, "Objects" | "Optional" | "String"))
        .then(|| owner.to_owned())
    })
}

/// `extends ServiceImpl<UserMapper, User>`、`IService<User>`：不写前缀的 `lambdaQuery()` 查的就是它。
pub fn service_entity(masked: &str) -> Option<String> {
    ["ServiceImpl", "IService"].iter().find_map(|name| {
        let at = words(masked, name, 0, masked.len())
            .find(|at| masked[at + name.len()..].trim_start().starts_with('<'))?;
        let open = skip_ws(masked, at + name.len());
        let close = find_matching(masked, open, '<', '>')?;
        let entity = masked[open + 1..close].rsplit(',').next()?.trim();
        // `BaseServiceImpl<M, T>` 里的 T 是类型参数，不是实体。
        (entity.chars().count() > 1 && entity.chars().all(ident_char)).then(|| entity.to_owned())
    })
}

pub struct Decl {
    pub var: String,
    pub wrapper_type: &'static str,
    pub entity: Option<String>,
    pub kind: &'static str,
    pub at: usize,
    /// `=` 后面表达式的起点。
    pub value: Option<usize>,
}

pub fn find_declarations(masked: &str) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    for (type_name, kind) in WRAPPER_TYPES {
        for (start, _) in masked.match_indices(type_name) {
            if joined_before(masked, start) || masked[..start].trim_end().ends_with("new") {
                continue;
            }
            let after_type = start + type_name.len();
            if masked[after_type..].starts_with(ident_char) {
                continue;
            }
            let (entity, cursor) = parse_generic(masked, after_type);
            let (var, var_end) = parse_ident_at(masked, skip_ws(masked, cursor));
            let after = skip_ws(masked, var_end);
            let assigned = masked[after..].starts_with('=');
            if var.is_empty() || !(assigned || masked[after..].starts_with(';')) {
                continue;
            }
            out.push(Decl {
                var,
                wrapper_type: type_name,
                entity,
                kind,
                at: start,
                value: assigned.then(|| skip_ws(masked, after + 1)),
            });
        }
    }
    out
}

/// 一个 Wrapper 被创建的位置。
pub struct Origin {
    pub at: usize,
    /// 创建表达式结束处，后面接着链式调用。
    pub end: usize,
    pub wrapper_type: &'static str,
    pub kind: &'static str,
    pub entity: Option<String>,
    /// 构造参数；`User.class` 之外的是带着条件的实体。
    pub args: Vec<(usize, usize)>,
    /// `service.lambdaQuery()` 的方法名：自己就能执行，不用交给 Mapper。
    pub fluent: Option<&'static str>,
}

pub fn find_origins(masked: &str) -> Vec<Origin> {
    let mut starts: Vec<usize> = ["new", "Wrappers"]
        .iter()
        .flat_map(|word| masked.match_indices(word))
        .map(|(at, _)| at)
        .filter(|at| !masked[..*at].ends_with(ident_char))
        .collect();
    starts.sort_unstable();
    let mut out: Vec<_> = starts
        .into_iter()
        .filter_map(|at| origin_at(masked, at))
        .collect();
    let service = service_entity(masked);
    for (name, wrapper_type, kind) in [
        ("lambdaQuery", "LambdaQueryWrapper", "select"),
        ("lambdaUpdate", "LambdaUpdateWrapper", "update"),
        ("query", "QueryWrapper", "select"),
        ("update", "UpdateWrapper", "update"),
    ] {
        for (at, _) in masked.match_indices(name) {
            let after = at + name.len();
            let open = skip_ws(masked, after);
            if masked[..at].ends_with(ident_char)
                || masked[after..].starts_with(ident_char)
                || !masked[open..].starts_with('(')
                || out.iter().any(|o| o.at < at && at < o.end)
            {
                continue;
            }
            let Some(close) = find_matching(masked, open, '(', ')') else {
                continue;
            };
            let args = split_spans(masked, open + 1, close);
            // 方法声明 `LambdaQueryChainWrapper<User> lambdaQuery() {` 不是调用。
            if masked[skip_ws(masked, close + 1)..].starts_with('{')
                || (!name.starts_with("lambda") && !args.is_empty())
            {
                continue;
            }
            let receiver = masked[..at].trim_end().strip_suffix('.').map(|before| {
                let before = before.trim_end();
                before[crate::syntax::text::after_last(before, |c| !ident_char(c))..].to_owned()
            });
            let own = receiver.is_none_or(|name| matches!(&*name, "this" | "super"));
            out.push(Origin {
                at,
                end: close + 1,
                wrapper_type,
                kind,
                entity: class_argument(masked, open, close)
                    .or_else(|| service.clone().filter(|_| own)),
                args,
                fluent: Some(name),
            });
        }
    }
    out
}

/// `lambdaQuery(User.class)` 的 `User`。
pub fn class_argument(masked: &str, open: usize, close: usize) -> Option<String> {
    let class = masked[open + 1..close].trim().strip_suffix(".class")?;
    Some(class.trim().rsplit('.').next()?.to_owned())
}

/// `at` 处是不是 `new XxxWrapper<…>(…)` 或 `Wrappers.<X>lambdaQuery(…)`。
pub fn origin_at(masked: &str, at: usize) -> Option<Origin> {
    let (word, end) = parse_ident_at(masked, at);
    let (wrapper_type, kind, entity, open) = match word.as_str() {
        "new" => {
            let (name, end) = parse_ident_at(masked, skip_ws(masked, end));
            let (wrapper_type, kind) = WRAPPER_TYPES.iter().find(|(n, _)| *n == name)?;
            let (entity, end) = parse_generic(masked, end);
            (*wrapper_type, *kind, entity, skip_ws(masked, end))
        }
        "Wrappers" => {
            let dot = skip_ws(masked, end);
            if !masked[dot..].starts_with('.') {
                return None;
            }
            let (entity, end) = parse_generic(masked, dot + 1);
            let (name, end) = parse_ident_at(masked, skip_ws(masked, end));
            let (wrapper_type, kind) = match name.as_str() {
                "lambdaQuery" => ("LambdaQueryWrapper", "select"),
                "query" => ("QueryWrapper", "select"),
                "lambdaUpdate" => ("LambdaUpdateWrapper", "update"),
                "update" => ("UpdateWrapper", "update"),
                _ => return None,
            };
            (wrapper_type, kind, entity, skip_ws(masked, end))
        }
        _ => return None,
    };
    if !masked[open..].starts_with('(') {
        return None;
    }
    let close = find_matching(masked, open, '(', ')')?;
    Some(Origin {
        at,
        end: close + 1,
        wrapper_type,
        kind,
        entity: entity.or_else(|| class_argument(masked, open, close)),
        args: split_spans(masked, open + 1, close),
        fluent: None,
    })
}

/// `x = <at>` 的 `x`；只认紧挨着的赋值，不越过 `mapper.selectList(`。
pub fn assigned_variable(masked: &str, at: usize) -> Option<String> {
    let lhs = masked[..at].trim_end().strip_suffix('=')?;
    if lhs.ends_with(['=', '!', '<', '>']) {
        return None;
    }
    let lhs = lhs.trim_end();
    let name = lhs.rsplit(|c: char| !ident_char(c)).next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// `at` 处的表达式是哪个方法的参数：`mapper.selectList(<at>` → `selectList` 和左括号的位置。
pub fn enclosing_call(masked: &str, at: usize) -> Option<(String, usize)> {
    let mut depth = 0;
    for (i, ch) in masked[..at].char_indices().rev() {
        match ch {
            ')' | '}' | ']' => depth += 1,
            '(' | '{' | '[' if depth > 0 => depth -= 1,
            '(' => {
                let before = masked[..i].trim_end();
                let name = before.rsplit(|c: char| !ident_char(c)).next()?;
                return (!name.is_empty()).then(|| (name.to_owned(), i));
            }
            '{' | '[' | ';' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// 执行 Wrapper 的方法决定是查、改还是删。
pub fn consumer_method_kind(method: &str) -> Option<&'static str> {
    let starts = |names: &[&str]| names.iter().any(|name| method.starts_with(name));
    if starts(&["delete", "remove"]) {
        Some("delete")
    } else if starts(&["update"]) {
        Some("update")
    } else if starts(&[
        "select", "list", "get", "one", "count", "page", "exists", "maps", "objs",
    ]) {
        Some("select")
    } else {
        None
    }
}

/// BaseMapper、IService 和链式 Wrapper 自带的方法；名字相近的多半是自己写的 SQL。
pub const PLUS_METHODS: &[&str] = &[
    "selectList",
    "selectOne",
    "selectCount",
    "selectMaps",
    "selectObjs",
    "selectPage",
    "selectMapsPage",
    "selectWithCursor",
    "exists",
    "delete",
    "update",
    "remove",
    "list",
    "listMaps",
    "listObjs",
    "one",
    "oneOpt",
    "getOne",
    "getOneOpt",
    "getMap",
    "getObj",
    "count",
    "page",
    "pageMaps",
];

/// 只看一眼 Wrapper、不会往里加条件的方法。
pub const HARMLESS: &[&str] = &[
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "println",
    "print",
    "notNull",
    "isNull",
    "nonNull",
    "requireNonNull",
    "if",
];

/// `at` 处开始的 `.method(…)` 链，以及让它停下的方法（`list`、`count`……）。
pub fn chain_calls(masked: &str, at: usize) -> (Vec<RawCall>, Option<RawCall>) {
    let mut out = Vec::new();
    let mut cursor = skip_ws(masked, at);
    while masked[cursor..].starts_with('.') {
        let start = skip_ws(masked, cursor + 1);
        let (method, method_end) = parse_ident_at(masked, start);
        let open = skip_ws(masked, method_end);
        if method.is_empty() || !masked[open..].starts_with('(') {
            break;
        }
        let Some(close) = find_matching(masked, open, '(', ')') else {
            break;
        };
        let call = RawCall {
            args: split_spans(masked, open + 1, close),
            method,
            start,
        };
        // `lambdaQuery().eq(…).exists()` 是执行，`exists("select …")` 才是条件。
        let own = WRAPPER_METHODS.contains(&&*call.method)
            && !(call.method == "exists" && call.args.is_empty());
        let ends = ["get", "is", "to", "nonEmpty", "equals", "hashCode"];
        if !own
            && (consumer_method_kind(&call.method).is_some()
                || ends.iter().any(|name| call.method.starts_with(name)))
        {
            return (out, Some(call));
        }
        // 别的名字当成不认识的条件记下来：停在这里会丢掉它后面的条件。
        if !matches!(&*call.method, "lambda" | "getWrapper" | "clone") {
            out.push(call);
        }
        cursor = skip_ws(masked, close + 1);
    }
    (out, None)
}

/// `w -> w.eq(…)` 或 `w -> { … }` 里对参数的调用，以及 lambda 体的起点。
pub fn lambda_calls(masked: &str, (from, to): (usize, usize)) -> Option<(usize, Vec<RawCall>)> {
    let arrow = from + masked[from..to].find("->")?;
    let head = masked[from..arrow].trim().trim_end_matches(')').trim_end();
    let var = head.rsplit(|c: char| !ident_char(c)).next()?;
    let body = skip_ws(masked, arrow + 2);
    if var.is_empty() || body >= to {
        return None;
    }
    if !masked[body..].starts_with('{') {
        // 不是从参数开始的表达式（`w -> fill(w)`）看不出加了什么。
        let first = words(masked, var, body, to).next()? == body;
        return first.then(|| (body, chain_calls(masked, body + var.len()).0));
    }
    let calls = words(masked, var, body, to)
        .flat_map(|at| chain_calls(masked, at + var.len()).0)
        .collect();
    Some((body, calls))
}

pub fn parse_generic(masked: &str, at: usize) -> (Option<String>, usize) {
    let cursor = skip_ws(masked, at);
    if !masked[cursor..].starts_with('<') {
        return (None, cursor);
    }
    let Some(end) = find_matching(masked, cursor, '<', '>') else {
        return (None, cursor);
    };
    let inner = masked[cursor + 1..end].trim();
    let entity = if inner.is_empty() {
        None
    } else {
        inner
            .split(',')
            .next()
            .map(|part| part.trim().trim_end_matches('?').to_owned())
            .filter(|part| !part.is_empty())
    };
    (entity, end + 1)
}

pub fn parse_ident_at(masked: &str, at: usize) -> (String, usize) {
    let mut end = at;
    while end < masked.len() {
        let Some(ch) = masked[end..].chars().next() else {
            break;
        };
        if ident_char(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    if end == at {
        return (String::new(), at);
    }
    let name = masked[at..end].to_owned();
    if name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return (String::new(), at);
    }
    (name, end)
}

/// 最近的包裹花括号块 `(open, close)` 字节范围；没有外层块时退回整段文本。
pub fn enclosing_block(masked: &str, at: usize) -> (usize, usize) {
    let bytes = masked.as_bytes();
    let mut depth = 0i32;
    let mut index = at.min(bytes.len());
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    let end = find_matching(masked, index, '{', '}').unwrap_or(masked.len());
                    return (index, end);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    (0, masked.len())
}

/// 按顶层逗号切分实参的区间；空的不算。
pub fn split_spans(masked: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = from;
    let mut depth = 0i32;
    for (offset, ch) in masked[from..to].char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth <= 0 => {
                out.push((start, from + offset));
                start = from + offset + 1;
            }
            _ => {}
        }
    }
    // 字符串在遮蔽后也是空白，所以只有完全没有内容的结尾才不算参数。
    if start < to {
        out.push((start, to));
    }
    out
}

/// 按顶层逗号切分实参，保留原始文本（字符串、lambda、嵌套调用）。
pub fn split_args(text: &str, masked: &str, from: usize, to: usize) -> Vec<String> {
    split_spans(masked, from, to)
        .into_iter()
        .map(|(start, end)| text[start..end].trim().to_owned())
        .filter(|arg| !arg.is_empty())
        .collect()
}

/// `at` 处的语句在哪里结束：代码块、`if … else …`，或到分号为止。
pub fn statement_end(masked: &str, at: usize) -> usize {
    let at = skip_ws(masked, at);
    if masked[at..].starts_with('{') {
        return find_matching(masked, at, '{', '}').map_or(masked.len(), |end| end + 1);
    }
    let (word, end) = parse_ident_at(masked, at);
    if matches!(&*word, "if" | "for" | "while")
        && masked[skip_ws(masked, end)..].starts_with('(')
        && let Some(close) = find_matching(masked, skip_ws(masked, end), '(', ')')
    {
        let then = statement_end(masked, close + 1);
        return match else_branch(masked, then).filter(|_| word == "if") {
            Some(branch) => statement_end(masked, branch),
            None => then,
        };
    }
    let mut depth = 0i32;
    for (offset, ch) in masked[at..].char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return at + offset;
                }
            }
            ';' if depth == 0 => return at + offset + 1,
            _ => {}
        }
    }
    masked.len()
}

/// 紧跟在 `at` 后面的 `else` 所管的语句。
pub fn else_branch(masked: &str, at: usize) -> Option<usize> {
    let (word, end) = parse_ident_at(masked, skip_ws(masked, at));
    (word == "else").then(|| skip_ws(masked, end))
}

/// `[from, at)` 里管着 `at` 的 `keyword (…)`：关键字的位置和括号的区间。
pub fn heads<'a>(
    masked: &'a str,
    keyword: &'a str,
    from: usize,
    at: usize,
) -> impl Iterator<Item = (usize, (usize, usize))> + 'a {
    words(masked, keyword, from.min(at), at).filter_map(move |start| {
        let open = skip_ws(masked, start + keyword.len());
        if !masked[open..].starts_with('(') {
            return None;
        }
        let close = find_matching(masked, open, '(', ')')?;
        (close < at).then_some((start, (open + 1, close)))
    })
}

/// 包着调用点的每一层 `if`：位置、条件，以及调用在成立的分支（true）还是 `else` 里。
pub fn enclosing_ifs(masked: &str, from: usize, at: usize) -> Vec<(usize, (usize, usize), bool)> {
    heads(masked, "if", from, at)
        .filter_map(|(start, condition)| {
            let then = statement_end(masked, condition.1 + 1);
            if at < then {
                return Some((start, condition, true));
            }
            let branch = else_branch(masked, then)?;
            (branch <= at && at < statement_end(masked, branch))
                .then_some((start, condition, false))
        })
        .collect()
}

pub fn in_loop_or_switch(masked: &str, from: usize, at: usize) -> bool {
    ["for", "while", "switch"].iter().any(|keyword| {
        heads(masked, keyword, from, at).any(|(_, head)| at < statement_end(masked, head.1 + 1))
    })
}

/// 找出 `eq(col, null)` / `ne(col, null)` 这类恒假条件调用的位置（字节偏移与方法名）。
pub fn null_condition_calls(text: &str) -> Vec<(usize, String)> {
    let masked = mask_java(text);
    let mut out = Vec::new();
    for method in ["eq", "ne", "gt", "ge", "lt", "le", "between", "notBetween"] {
        let mut search = 0;
        while let Some(offset) = masked[search..].find(method) {
            let start = search + offset;
            search = start + method.len();
            if start > 0 && masked[..start].chars().next_back().is_some_and(ident_char) {
                continue;
            }
            let open = skip_ws(&masked, start + method.len());
            if !masked[open..].starts_with('(') {
                continue;
            }
            let Some(close) = find_matching(&masked, open, '(', ')') else {
                continue;
            };
            let args = split_args(text, &masked, open + 1, close);
            // 去掉可能的布尔守卫参数后，检查值参数是否为 null。
            let condition_first =
                args.len() >= 3 && !args[0].contains("::") && !args[0].starts_with('"');
            let value_arg = args.last().map(|arg| arg.trim());
            if value_arg == Some("null")
                && args.len() >= 2
                && args.len() <= if condition_first { 4 } else { 3 }
            {
                let label = args
                    .iter()
                    .map(|arg| arg.trim())
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push((start, format!("{method}({label})")));
            }
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out
}
