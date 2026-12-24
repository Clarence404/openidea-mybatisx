//! MyBatis-Plus Wrapper 链静态解析：把 LambdaQueryWrapper / QueryWrapper /
//! LambdaUpdateWrapper / UpdateWrapper 的常见调用还原成 SQL 预览（不连数据库）。
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::text::{camel_to_snake, find_matching, mask_java, skip_ws};

/// Java 标识符字符（不含 `.`；`text::is_word_char` 把点也当作单词字符）。
fn ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// 前一个字符是标识符或成员访问点时，说明当前单词只是更长单词/成员的一部分。
fn joined_before(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_some_and(|ch| ident_char(ch) || ch == '.')
}

/// 支持的 Wrapper 类型与默认动作。
const WRAPPER_TYPES: &[(&str, &str)] = &[
    ("LambdaQueryWrapper", "select"),
    ("QueryWrapper", "select"),
    ("LambdaUpdateWrapper", "update"),
    ("UpdateWrapper", "update"),
];

/// 由项目实体解析出的表名与字段列映射。
#[derive(Clone, Debug, Default)]
pub struct EntityInfo {
    pub table: String,
    pub columns: Vec<(String, String)>,
}

impl EntityInfo {
    /// 实体属性名映射到数据库列名；未知属性按驼峰转下划线推断。
    pub fn column(&self, property: &str) -> String {
        self.columns
            .iter()
            .find(|(field, _)| field == property)
            .map(|(_, column)| column.clone())
            .unwrap_or_else(|| camel_to_snake(property))
    }
}

#[derive(Clone, Debug)]
pub struct Toggle {
    pub id: String,
    /// 条件来源：`if (...)` 的表达式或布尔守卫参数。
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct Call {
    pub method: String,
    /// 去除布尔守卫参数后的实参文本。
    pub args: Vec<String>,
    /// 该调用默认开启，可被面板开关关闭。
    pub toggle: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Chain {
    pub id: String,
    pub path: String,
    pub variable: String,
    pub wrapper_type: String,
    pub kind: String,
    pub entity: String,
    pub line: u32,
    pub toggles: Vec<Toggle>,
    pub calls: Vec<Call>,
}

impl Chain {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "path": self.path,
            "variable": self.variable,
            "wrapperType": self.wrapper_type,
            "kind": self.kind,
            "entity": self.entity,
            "line": self.line,
            "toggles": self.toggles.iter().map(|t| json!({
                "id": t.id, "label": t.label, "kind": t.kind,
            })).collect::<Vec<_>>(),
            "calls": self.calls.iter().map(|c| json!({
                "method": c.method, "args": c.args, "toggle": c.toggle,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let calls: Vec<Call> = value["calls"]
            .as_array()?
            .iter()
            .filter_map(|call| {
                Some(Call {
                    method: call["method"].as_str()?.to_owned(),
                    args: call["args"]
                        .as_array()
                        .map(|args| {
                            args.iter()
                                .map(|arg| arg.as_str().unwrap_or("").to_owned())
                                .collect()
                        })
                        .unwrap_or_default(),
                    toggle: call["toggle"].as_str().map(str::to_owned),
                })
            })
            .collect();
        let toggles: Vec<Toggle> = value["toggles"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(Toggle {
                            id: item["id"].as_str()?.to_owned(),
                            label: item["label"].as_str().unwrap_or("").to_owned(),
                            kind: item["kind"].as_str().unwrap_or("cond").to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Chain {
            id: value["id"].as_str()?.to_owned(),
            path: value["path"].as_str().unwrap_or("").to_owned(),
            variable: value["variable"].as_str().unwrap_or("").to_owned(),
            wrapper_type: value["wrapperType"].as_str().unwrap_or("").to_owned(),
            kind: value["kind"].as_str().unwrap_or("select").to_owned(),
            entity: value["entity"].as_str().unwrap_or("").to_owned(),
            line: value["line"].as_u64().unwrap_or(0) as u32,
            toggles,
            calls,
        })
    }
}

/// 单个 Wrapper 渲染结果。
#[derive(Clone, Debug)]
pub struct RenderResult {
    pub sql: String,
    pub params: Vec<Value>,
    pub warnings: Vec<String>,
    pub skipped: Vec<String>,
    pub statement_kind: String,
}

impl RenderResult {
    pub fn to_json(&self) -> Value {
        json!({
            "sql": self.sql,
            "params": self.params,
            "warnings": self.warnings,
            "skipped": self.skipped,
            "kind": self.statement_kind,
        })
    }
}

/// 解析一段 Java 源码中的所有 Wrapper 链。
pub fn analyze(text: &str, path: &str) -> Vec<Chain> {
    let masked = mask_java(text);
    let declarations = find_declarations(&masked);
    let mut chains = Vec::new();
    // 同一作用域（最近的 `{...}` 块）内同名声明只取首次命中：`new Xxx<>()`
    // 与 `Wrappers.lambdaQuery()` 两条扫描路径可能指向同一条声明。
    let mut seen: HashSet<(String, usize)> = HashSet::new();
    for decl in declarations {
        let (scope_start, scope_end) = enclosing_block(&masked, decl.at);
        if !seen.insert((decl.var.clone(), scope_start)) {
            continue;
        }
        let calls = collect_calls(text, &masked, &decl.var, decl.at, scope_end);
        let has_consumer = [
            "selectList",
            "selectOne",
            "selectPage",
            "selectCount",
            "selectMaps",
            "selectObjs",
            "selectVoList",
            "exists",
            "select",
            "update",
            "delete",
        ]
        .iter()
        .any(|name| call_contains_var(text, &masked, name, &decl.var, scope_start, scope_end));
        if calls.is_empty() && !has_consumer {
            continue;
        }
        let entity = decl
            .entity
            .clone()
            .or_else(|| infer_entity_from_rhs(&masked, decl.at))
            .unwrap_or_else(|| "Entity".into());
        let mut toggles = Vec::new();
        let mut rendered_calls = Vec::new();
        for (raw, args, start) in calls {
            let toggle_if = enclosing_if_condition(text, &masked, start);
            let mut toggle = None;
            if let Some(condition) = toggle_if {
                let id = format!("t{}", toggles.len());
                toggles.push(Toggle {
                    id: id.clone(),
                    label: format!("if ({})", condition.trim()),
                    kind: "if".into(),
                });
                toggle = Some(id);
            }
            let (method, args) = normalize_call(&raw, args);
            let args = if toggle.is_none() {
                match split_condition_arg(&method, &args) {
                    Some((condition, rest)) => {
                        let id = format!("t{}", toggles.len());
                        toggles.push(Toggle {
                            id: id.clone(),
                            label: condition,
                            kind: "cond".into(),
                        });
                        toggle = Some(id);
                        rest
                    }
                    None => args,
                }
            } else {
                args
            };
            rendered_calls.push(Call {
                method,
                args,
                toggle,
            });
        }
        let kind = detect_kind(
            text,
            &masked,
            &decl.var,
            &decl.kind,
            &rendered_calls,
            scope_start,
            scope_end,
        );
        let line = crate::text::line_of(text, decl.at);
        // 行号加入 id，避免不同方法里的同名 Wrapper 生成重复键。
        let id = format!("{path}#{}:{line}", decl.var);
        chains.push(Chain {
            id,
            path: path.to_owned(),
            variable: decl.var,
            wrapper_type: decl.wrapper_type,
            kind,
            entity,
            line,
            toggles,
            calls: rendered_calls,
        });
    }
    chains
}

struct Decl {
    var: String,
    wrapper_type: String,
    entity: Option<String>,
    kind: String,
    at: usize,
}

fn find_declarations(masked: &str) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    for (type_name, kind) in WRAPPER_TYPES {
        let mut search = 0;
        while let Some(offset) = masked[search..].find(type_name) {
            let start = search + offset;
            search = start + type_name.len();
            if start > 0 && joined_before(masked, start) {
                continue;
            }
            let after_type = start + type_name.len();
            if masked[after_type..].chars().next().is_some_and(ident_char) {
                continue;
            }
            // 跳过 `new Xxx<...>()` 这种构造表达式，由下面的赋值扫描处理。
            let trimmed_before = masked[..start].trim_end();
            let is_new = trimmed_before.ends_with("new");
            let (entity, cursor) = parse_generic(masked, after_type);
            let cursor = skip_ws(masked, cursor);
            if is_new {
                continue;
            }
            let (var, var_end) = parse_ident_at(masked, cursor);
            if var.is_empty() {
                continue;
            }
            let after = skip_ws(masked, var_end);
            if !(masked[after..].starts_with('=') || masked[after..].starts_with(';')) {
                continue;
            }
            out.push(Decl {
                var,
                wrapper_type: (*type_name).to_owned(),
                entity,
                kind: (*kind).to_owned(),
                at: start,
            });
        }
        // `var x = new LambdaQueryWrapper<User>();` 与 `x = new LambdaQueryWrapper<>();`
        let pattern = format!("new {type_name}");
        let mut rhs_search = 0;
        while let Some(offset) = masked[rhs_search..].find(&pattern) {
            let start = rhs_search + offset;
            rhs_search = start + pattern.len();
            let before = masked[..start].trim_end();
            if before.chars().next_back().is_some_and(ident_char) {
                continue;
            }
            let (entity, cursor) = parse_generic(masked, start + pattern.len());
            // 只接受真实构造调用，避免把类型参数位置误当成变量声明。
            if !masked[skip_ws(masked, cursor)..].starts_with('(') {
                continue;
            }
            if let Some(var) = variable_before_assign(masked, start) {
                out.push(Decl {
                    var,
                    wrapper_type: (*type_name).to_owned(),
                    entity,
                    kind: (*kind).to_owned(),
                    at: start,
                });
            }
        }
        // `Wrappers.<User>lambdaQuery()` / `Wrappers.lambdaQuery()`
        let mut wrappers_search = 0;
        while let Some(offset) = masked[wrappers_search..].find("Wrappers") {
            let start = wrappers_search + offset;
            wrappers_search = start + "Wrappers".len();
            let after = skip_ws(masked, start + "Wrappers".len());
            if !masked[after..].starts_with('.') {
                continue;
            }
            let mut cursor = skip_ws(masked, after + 1);
            let (entity, generic_end) = if masked[cursor..].starts_with('<') {
                let (entity, end) = parse_generic(masked, cursor);
                (entity, end)
            } else {
                (None, cursor)
            };
            cursor = skip_ws(masked, generic_end);
            let (name, name_end) = parse_ident_at(masked, cursor);
            let factory_kind = match name.as_str() {
                "lambdaQuery" | "query" => Some(("LambdaQueryWrapper", "select")),
                "lambdaUpdate" | "update" => Some(("LambdaUpdateWrapper", "update")),
                _ => None,
            };
            let Some((wrapper_type, kind)) = factory_kind else {
                continue;
            };
            if let Some(var) = variable_before_assign(masked, start) {
                out.push(Decl {
                    var,
                    wrapper_type: wrapper_type.to_owned(),
                    entity,
                    kind: kind.to_owned(),
                    at: name_end,
                });
            }
        }
    }
    out.sort_by_key(|decl| decl.at);
    out
}

fn parse_generic(masked: &str, at: usize) -> (Option<String>, usize) {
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

fn parse_ident_at(masked: &str, at: usize) -> (String, usize) {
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

fn variable_before_assign(masked: &str, at: usize) -> Option<String> {
    let before = &masked[..at];
    let stmt_start = before.rfind([';', '{', '}']).map_or(0, |index| index + 1);
    let segment = &before[stmt_start..];
    let eq = segment.rfind('=')?;
    let lhs = segment[..eq].trim_end();
    let name = lhs
        .rsplit(|c: char| !ident_char(c))
        .find(|part| !part.is_empty())?;
    Some(name.to_owned())
}

fn infer_entity_from_rhs(masked: &str, at: usize) -> Option<String> {
    let before = &masked[..at];
    let stmt_start = before.rfind([';', '{', '}']).map_or(0, |index| index + 1);
    let segment = &masked[stmt_start..];
    let eq = segment.find('=')?;
    let rhs = &segment[eq + 1..];
    let generic_start = rhs.find('<')?;
    let generic_end = find_matching(rhs, generic_start, '<', '>')?;
    let inner = rhs[generic_start + 1..generic_end].trim();
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_owned())
    }
}

/// 收集 `var.method(...)` 链，返回（原始方法名, 实参文本, 调用起始字节）。
fn collect_calls(
    text: &str,
    masked: &str,
    var: &str,
    from: usize,
    to: usize,
) -> Vec<(String, Vec<String>, usize)> {
    let mut out = Vec::new();
    let mut search = from.min(to);
    while search < to
        && let Some(offset) = masked[search..to].find(var)
    {
        let start = search + offset;
        search = start + var.len();
        if start >= to {
            break;
        }
        if start > 0 && joined_before(masked, start) {
            continue;
        }
        let after = masked[start + var.len()..].chars().next().unwrap_or(' ');
        if ident_char(after) {
            continue;
        }
        let mut cursor = skip_ws(masked, start + var.len());
        // 链式调用可能先出现 `var.lambda()` 过渡，再继续取条件。
        let mut round = 0;
        while masked[cursor..].starts_with('.') && round < 64 {
            round += 1;
            cursor = skip_ws(masked, cursor + 1);
            let (method, method_end) = parse_ident_at(masked, cursor);
            if method.is_empty() {
                break;
            }
            let open = skip_ws(masked, method_end);
            if !masked[open..].starts_with('(') {
                break;
            }
            let Some(close) = find_matching(masked, open, '(', ')') else {
                break;
            };
            if method != "lambda" && method != "getWrapper" {
                let args = split_args(text, masked, open + 1, close);
                out.push((method, args, start));
            }
            search = close + 1;
            cursor = skip_ws(masked, close + 1);
            if search >= to {
                break;
            }
        }
    }
    out
}

/// 最近的包裹花括号块 `(open, close)` 字节范围；没有外层块时退回整段文本。
fn enclosing_block(masked: &str, at: usize) -> (usize, usize) {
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

/// 按顶层逗号切分实参，保留原始文本（字符串、lambda、嵌套调用）。
fn split_args(text: &str, masked: &str, from: usize, to: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = from;
    let mut depth = 0i32;
    let mut index = from;
    while index < to {
        let ch = masked[index..].chars().next().unwrap_or(' ');
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth <= 0 => {
                let arg = text[start..index].trim();
                if !arg.is_empty() {
                    out.push(arg.to_owned());
                }
                start = index + ch.len_utf8();
            }
            _ => {}
        }
        index += ch.len_utf8();
    }
    let tail = text[start..to].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

/// 找到包裹调用点的最内层 `if (...)` 块条件。
fn enclosing_if_condition(text: &str, masked: &str, at: usize) -> Option<String> {
    let before = &masked[..at];
    let mut best: Option<(usize, String)> = None;
    let mut search = 0;
    while let Some(offset) = before[search..].find("if") {
        let start = search + offset;
        search = start + 2;
        if start > 0 && joined_before(masked, start) {
            continue;
        }
        let after = masked[start + 2..].chars().next().unwrap_or(' ');
        if ident_char(after) {
            continue;
        }
        let open = skip_ws(masked, start + 2);
        if !masked[open..].starts_with('(') {
            continue;
        }
        let Some(close) = find_matching(masked, open, '(', ')') else {
            continue;
        };
        let brace = skip_ws(masked, close + 1);
        if !masked[brace..].starts_with('{') {
            continue;
        }
        let Some(block_end) = find_matching(masked, brace, '{', '}') else {
            continue;
        };
        if brace < at && at < block_end {
            let condition = text[open + 1..close].trim().to_owned();
            if best.as_ref().is_none_or(|(pos, _)| start > *pos) {
                best = Some((start, condition));
            }
        }
    }
    best.map(|(_, condition)| condition)
}

/// MyBatis-Plus 常见条件方法在「无布尔守卫」时的实参个数，`None` 表示不定长。
fn base_arity(method: &str) -> Option<usize> {
    match method {
        "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "like" | "notLike" | "likeLeft" | "likeRight" => {
            Some(2)
        }
        "between" | "notBetween" => Some(3),
        "in" | "notIn" => Some(2),
        "isNull" | "isNotNull" => Some(1),
        "set" => Some(2),
        "setSql" => Some(1),
        "orderByAsc" | "orderByDesc" | "groupBy" | "having" | "last" | "exists" | "notExists"
        | "apply" => Some(1),
        "distinct" => Some(0),
        _ => None,
    }
}

/// 找出「条件在前」的重载并剥离首个布尔守卫参数。
fn split_condition_arg(method: &str, args: &[String]) -> Option<(String, Vec<String>)> {
    // `and(cond, w -> ...)` / `or(cond, w -> ...)` 的守卫参数在 lambda 之前。
    if matches!(method, "and" | "or" | "nested" | "not")
        && args.len() == 2
        && args[1].contains("->")
    {
        return Some((args[0].trim().to_owned(), vec![args[1].clone()]));
    }
    let arity = base_arity(method)?;
    if args.len() == arity + 1 && (method != "orderByAsc" && method != "orderByDesc") {
        // 首个参数看起来是布尔表达式而不是列引用时，才认定为条件参数。
        let first = args[0].trim();
        let looks_like_column =
            first.contains("::") || first.starts_with('"') || first.starts_with('\'');
        if !looks_like_column {
            return Some((first.to_owned(), args[1..].to_vec()));
        }
    }
    None
}

fn normalize_call(method: &str, args: Vec<String>) -> (String, Vec<String>) {
    // `eq(true, col, val)` 等条件重载在 arity 层已处理；这里只清理多余空白。
    (method.to_owned(), args)
}

fn detect_kind(
    text: &str,
    masked: &str,
    var: &str,
    default_kind: &str,
    calls: &[Call],
    scope_start: usize,
    scope_end: usize,
) -> String {
    if calls
        .iter()
        .any(|call| call.method == "set" || call.method == "setSql")
    {
        return "update".to_owned();
    }
    for name in [
        "selectList",
        "selectOne",
        "selectPage",
        "selectCount",
        "selectMaps",
        "selectObjs",
        "selectVoList",
        "exists",
        "select",
    ] {
        if call_contains_var(text, masked, name, var, scope_start, scope_end) {
            return "select".to_owned();
        }
    }
    for name in ["update", "updateById"] {
        if call_contains_var(text, masked, name, var, scope_start, scope_end) {
            return "update".to_owned();
        }
    }
    for name in ["delete", "deleteById"] {
        if call_contains_var(text, masked, name, var, scope_start, scope_end) {
            return "delete".to_owned();
        }
    }
    default_kind.to_owned()
}

fn call_contains_var(
    text: &str,
    masked: &str,
    method: &str,
    var: &str,
    scope_start: usize,
    scope_end: usize,
) -> bool {
    let mut search = scope_start.min(scope_end);
    while search < scope_end
        && let Some(offset) = masked[search..scope_end].find(method)
    {
        let start = search + offset;
        search = start + method.len();
        // 消费方通常是 `mapper.delete(qw)` 这种成员调用，因此只排除标识符紧邻的情况。
        if start > 0 && masked[..start].chars().next_back().is_some_and(ident_char) {
            continue;
        }
        let after = masked[start + method.len()..].chars().next().unwrap_or(' ');
        if ident_char(after) {
            continue;
        }
        let open = skip_ws(masked, start + method.len());
        if !masked[open..].starts_with('(') {
            continue;
        }
        let Some(close) = find_matching(masked, open, '(', ')') else {
            continue;
        };
        for arg in split_args(text, masked, open + 1, close) {
            if arg.trim() == var {
                return true;
            }
        }
    }
    false
}

/// 渲染一条 Wrapper 链；`disabled` 是面板关闭的开关 id。
pub fn render(
    chain: &Chain,
    entities: &HashMap<String, EntityInfo>,
    disabled: &HashSet<String>,
) -> RenderResult {
    let entity = entities.get(&chain.entity);
    let table = entity
        .map(|info| info.table.clone())
        .filter(|table| !table.is_empty())
        .unwrap_or_else(|| camel_to_snake(&chain.entity));
    let mut builder = Builder {
        entity,
        params: Vec::new(),
        warnings: Vec::new(),
        skipped: Vec::new(),
    };
    let mut distinct = false;
    let mut columns: Vec<String> = Vec::new();
    let mut sets: Vec<String> = Vec::new();
    let mut where_parts: Vec<(bool, String)> = Vec::new();
    let mut order: Vec<String> = Vec::new();
    let mut group: Vec<String> = Vec::new();
    let mut having: Vec<String> = Vec::new();
    let mut tail: Vec<String> = Vec::new();
    let mut pending_or = false;
    for call in &chain.calls {
        if call
            .toggle
            .as_deref()
            .is_some_and(|toggle| disabled.contains(toggle))
        {
            continue;
        }
        let method = call.method.as_str();
        let args: Vec<&str> = call.args.iter().map(|arg| arg.trim()).collect();
        match method {
            "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "like" | "notLike" | "likeLeft"
            | "likeRight" => {
                let (Some(column), Some(value)) = (args.first(), args.get(1)) else {
                    builder.skip(method);
                    continue;
                };
                let Some(column) = builder.column(column) else {
                    builder.skip(method);
                    continue;
                };
                let operator = match method {
                    "ne" => " <> ",
                    "gt" => " > ",
                    "ge" => " >= ",
                    "lt" => " < ",
                    "le" => " <= ",
                    "like" | "likeLeft" | "likeRight" => " LIKE ",
                    "notLike" => " NOT LIKE ",
                    _ => " = ",
                };
                let placeholder = builder.param(&column, value, method);
                if method == "likeLeft" || method == "likeRight" {
                    builder.warnings.push(format!(
                        "{}.{} 的 {} 需要 MyBatis-Plus 自动加 % 通配符",
                        chain.variable, method, column
                    ));
                }
                where_parts.push((pending_or, format!("{column}{operator}{placeholder}")));
                pending_or = false;
            }
            "between" | "notBetween" => {
                let (Some(column), Some(low), Some(high)) =
                    (args.first(), args.get(1), args.get(2))
                else {
                    builder.skip(method);
                    continue;
                };
                let Some(column) = builder.column(column) else {
                    builder.skip(method);
                    continue;
                };
                let low_p = builder.param(&column, low, "between-low");
                let high_p = builder.param(&column, high, "between-high");
                let keyword = if method == "between" {
                    " BETWEEN "
                } else {
                    " NOT BETWEEN "
                };
                where_parts.push((pending_or, format!("{column}{keyword}{low_p} AND {high_p}")));
                pending_or = false;
            }
            "in" | "notIn" => {
                let (Some(column), Some(values)) = (args.first(), args.get(1)) else {
                    builder.skip(method);
                    continue;
                };
                let Some(column) = builder.column(column) else {
                    builder.skip(method);
                    continue;
                };
                let placeholder = builder.param(&column, values, method);
                let keyword = if method == "in" { " IN " } else { " NOT IN " };
                where_parts.push((pending_or, format!("{column}{keyword}({placeholder})")));
                pending_or = false;
            }
            "isNull" | "isNotNull" => {
                let Some(column) = args.first() else {
                    builder.skip(method);
                    continue;
                };
                let Some(column) = builder.column(column) else {
                    builder.skip(method);
                    continue;
                };
                let keyword = if method == "isNull" {
                    " IS NULL"
                } else {
                    " IS NOT NULL"
                };
                where_parts.push((pending_or, format!("{column}{keyword}")));
                pending_or = false;
            }
            "apply" => {
                let Some(template) = args.first() else {
                    builder.skip(method);
                    continue;
                };
                let Some(template) = builder.string_literal(template) else {
                    builder.skip(method);
                    continue;
                };
                let clause = builder.apply_template(&template, &args[1..]);
                where_parts.push((pending_or, clause));
                pending_or = false;
            }
            "exists" | "notExists" => {
                let Some(inner) = args.first() else {
                    builder.skip(method);
                    continue;
                };
                let Some(inner) = builder.string_literal(inner) else {
                    builder.skip(method);
                    continue;
                };
                let keyword = if method == "exists" {
                    "EXISTS ("
                } else {
                    "NOT EXISTS ("
                };
                where_parts.push((pending_or, format!("{keyword}{inner})")));
                pending_or = false;
            }
            "or" => {
                if let Some(lambda) = args.first() {
                    let nested = builder.render_nested(lambda);
                    where_parts.push((true, format!("({nested})")));
                    pending_or = false;
                } else {
                    pending_or = true;
                }
            }
            "and" | "nested" => {
                if let Some(lambda) = args.first() {
                    let nested = builder.render_nested(lambda);
                    where_parts.push((pending_or, format!("({nested})")));
                    pending_or = false;
                }
            }
            "not" => {
                if let Some(lambda) = args.first() {
                    let nested = builder.render_nested(lambda);
                    where_parts.push((pending_or, format!("NOT ({nested})")));
                    pending_or = false;
                }
            }
            "set" => {
                let (Some(column), Some(value)) = (args.first(), args.get(1)) else {
                    builder.skip(method);
                    continue;
                };
                let Some(column) = builder.column(column) else {
                    builder.skip(method);
                    continue;
                };
                let placeholder = builder.param(&column, value, "set");
                sets.push(format!("{column} = {placeholder}"));
            }
            "setSql" => {
                let Some(raw) = args.first() else {
                    builder.skip(method);
                    continue;
                };
                let Some(raw) = builder.string_literal(raw) else {
                    builder.skip(method);
                    continue;
                };
                sets.push(raw);
            }
            "select" => {
                for arg in &args {
                    if arg.ends_with(".class") || arg.contains("->") {
                        continue;
                    }
                    if let Some(column) = builder.column(arg) {
                        columns.push(column);
                    }
                }
            }
            "distinct" => distinct = true,
            "groupBy" => {
                for arg in &args {
                    if let Some(column) = builder.column(arg) {
                        group.push(column);
                    }
                }
            }
            "having" => {
                for arg in &args {
                    let Some(text) = builder.string_literal(arg) else {
                        continue;
                    };
                    having.push(text);
                }
            }
            "orderByAsc" | "orderByDesc" => {
                let direction = if method == "orderByAsc" {
                    "ASC"
                } else {
                    "DESC"
                };
                for arg in &args {
                    if let Some(column) = builder.column(arg) {
                        order.push(format!("{column} {direction}"));
                    }
                }
            }
            "orderBy" => {
                // orderBy(condition, isAsc, columns...)
                if args.len() >= 2 {
                    let asc = args[1].trim() == "true";
                    for arg in &args[2..] {
                        if let Some(column) = builder.column(arg) {
                            order.push(format!("{column} {}", if asc { "ASC" } else { "DESC" }));
                        }
                    }
                }
            }
            "last" => {
                if let Some(raw) = args.first()
                    && let Some(text) = builder.string_literal(raw)
                {
                    tail.push(text);
                }
            }
            "first" => {
                let limit = args
                    .first()
                    .map(|arg| arg.to_string())
                    .unwrap_or_else(|| "1".into());
                tail.push(format!("LIMIT {limit}"));
            }
            "lambda" => {}
            _ => builder.skip(method),
        }
    }
    let where_clause = join_clauses(&where_parts);
    let mut sql = String::new();
    match chain.kind.as_str() {
        "update" => {
            sql.push_str("UPDATE ");
            sql.push_str(&table);
            if !sets.is_empty() {
                sql.push_str("\nSET ");
                sql.push_str(&sets.join(", "));
            } else {
                builder
                    .warnings
                    .push("UpdateWrapper 没有调用 set(...)，UPDATE 缺少 SET 子句".into());
            }
            if !where_clause.is_empty() {
                sql.push_str("\nWHERE ");
                sql.push_str(&where_clause);
            } else {
                builder
                    .warnings
                    .push("UPDATE 缺少 WHERE 条件，会更新整张表".into());
            }
        }
        "delete" => {
            sql.push_str("DELETE FROM ");
            sql.push_str(&table);
            if !where_clause.is_empty() {
                sql.push_str("\nWHERE ");
                sql.push_str(&where_clause);
            } else {
                builder
                    .warnings
                    .push("DELETE 缺少 WHERE 条件，会删除整张表".into());
            }
        }
        _ => {
            sql.push_str(if distinct {
                "SELECT DISTINCT "
            } else {
                "SELECT "
            });
            if columns.is_empty() {
                sql.push('*');
            } else {
                sql.push_str(&columns.join(", "));
            }
            sql.push_str("\nFROM ");
            sql.push_str(&table);
            if !where_clause.is_empty() {
                sql.push_str("\nWHERE ");
                sql.push_str(&where_clause);
            }
            if !group.is_empty() {
                sql.push_str("\nGROUP BY ");
                sql.push_str(&group.join(", "));
            }
            if !having.is_empty() {
                sql.push_str("\nHAVING ");
                sql.push_str(&having.join(" AND "));
            }
            if !order.is_empty() {
                sql.push_str("\nORDER BY ");
                sql.push_str(&order.join(", "));
            }
        }
    }
    if !tail.is_empty() {
        sql.push('\n');
        sql.push_str(&tail.join(" "));
    }
    RenderResult {
        sql: sql.trim().to_owned(),
        params: builder.params,
        warnings: builder.warnings,
        skipped: builder.skipped,
        statement_kind: chain.kind.clone(),
    }
}

fn join_clauses(parts: &[(bool, String)]) -> String {
    let mut out = String::new();
    for (index, (or, clause)) in parts.iter().enumerate() {
        if index > 0 {
            out.push_str(if *or { " OR " } else { " AND " });
        }
        out.push_str(clause);
    }
    out
}

struct Builder<'a> {
    entity: Option<&'a EntityInfo>,
    params: Vec<Value>,
    warnings: Vec<String>,
    skipped: Vec<String>,
}

impl<'a> Builder<'a> {
    fn skip(&mut self, method: &str) {
        if !self.skipped.iter().any(|item| item == method) {
            self.skipped.push(method.to_owned());
        }
    }

    fn param(&mut self, column: &str, expr: &str, note: &str) -> String {
        let index = self.params.len() + 1;
        self.params.push(json!({
            "index": index,
            "column": column,
            "source": expr,
            "note": note,
        }));
        "?".to_owned()
    }

    fn string_literal(&self, expr: &str) -> Option<String> {
        let expr = expr.trim();
        if expr.starts_with('"') && expr.ends_with('"') && expr.len() >= 2 {
            Some(expr[1..expr.len() - 1].replace("\\\"", "\""))
        } else {
            None
        }
    }

    /// 解析列引用：`Entity::getField`、`Entity::field` 或字符串列名。
    fn column(&self, expr: &str) -> Option<String> {
        let expr = expr.trim();
        if let Some(literal) = self.string_literal(expr) {
            return (!literal.is_empty()).then_some(literal);
        }
        if let Some((_, method)) = expr.split_once("::") {
            let property = method
                .strip_prefix("get")
                .or_else(|| method.strip_prefix("is"))
                .map(decapitalize)
                .unwrap_or_else(|| method.to_owned());
            let column = match self.entity {
                Some(entity) => entity.column(&property),
                None => camel_to_snake(&property),
            };
            return (!column.is_empty()).then_some(column);
        }
        if expr.starts_with('\'') && expr.ends_with('\'') {
            return None;
        }
        // `this::getField` 已在 split_once 中覆盖；其余未知表达式不作为列名。
        None
    }

    fn apply_template(&mut self, template: &str, values: &[&str]) -> String {
        let mut out = String::new();
        let mut chars = template.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '{' {
                let mut digits = String::new();
                for next in chars.by_ref() {
                    if next == '}' {
                        break;
                    }
                    if next.is_ascii_digit() {
                        digits.push(next);
                    }
                }
                if let Ok(index) = digits.parse::<usize>()
                    && let Some(value) = values.get(index)
                {
                    out.push_str(&self.param("apply", value, "apply"));
                } else {
                    out.push_str("{}");
                }
            } else {
                out.push(ch);
            }
        }
        if out.contains('?') && !template.contains('{') {
            self.warnings
                .push("apply(...) 内的 ? 占位符不会自动计数，请检查参数顺序".into());
        }
        out
    }

    /// `and(w -> w.eq(...).ne(...))` 形式的嵌套条件，递归解析 lambda 体。
    fn render_nested(&mut self, lambda: &str) -> String {
        let masked = mask_java(lambda);
        let Some(arrow) = masked.find("->") else {
            return self.string_literal(lambda).unwrap_or_default();
        };
        let body = &lambda[arrow + 2..];
        let masked_body = &masked[arrow + 2..];
        let mut parts: Vec<(bool, String)> = Vec::new();
        let mut pending_or = false;
        let mut search = 0;
        while let Some(offset) = masked_body[search..].find('.') {
            let dot = search + offset;
            search = dot + 1;
            let (method, method_end) = parse_ident_at(masked_body, skip_ws(masked_body, dot + 1));
            if method.is_empty() {
                continue;
            }
            let open = skip_ws(masked_body, method_end);
            if !masked_body[open..].starts_with('(') {
                continue;
            }
            let Some(close) = find_matching(masked_body, open, '(', ')') else {
                continue;
            };
            search = close + 1;
            let args = split_args(body, masked_body, open + 1, close);
            let args_ref: Vec<&str> = args.iter().map(|arg| arg.trim()).collect();
            if method == "or" && args_ref.is_empty() {
                pending_or = true;
                continue;
            }
            if let (Some(column), Some(value)) = (args_ref.first(), args_ref.get(1)) {
                let Some(column) = self.column(column) else {
                    continue;
                };
                let clause = match method.as_str() {
                    "eq" => Some(format!("{column} = {}", self.param(&column, value, "eq"))),
                    "ne" => Some(format!("{column} <> {}", self.param(&column, value, "ne"))),
                    "gt" => Some(format!("{column} > {}", self.param(&column, value, "gt"))),
                    "ge" => Some(format!("{column} >= {}", self.param(&column, value, "ge"))),
                    "lt" => Some(format!("{column} < {}", self.param(&column, value, "lt"))),
                    "le" => Some(format!("{column} <= {}", self.param(&column, value, "le"))),
                    "like" => Some(format!(
                        "{column} LIKE {}",
                        self.param(&column, value, "like")
                    )),
                    "in" => Some(format!(
                        "{column} IN ({})",
                        self.param(&column, value, "in")
                    )),
                    "isNull" => Some(format!("{column} IS NULL")),
                    "isNotNull" => Some(format!("{column} IS NOT NULL")),
                    _ => None,
                };
                if let Some(clause) = clause {
                    parts.push((pending_or, clause));
                    pending_or = false;
                }
            } else if let Some(column) = args_ref.first().and_then(|column| self.column(column)) {
                match method.as_str() {
                    "isNull" => {
                        parts.push((pending_or, format!("{column} IS NULL")));
                        pending_or = false;
                    }
                    "isNotNull" => {
                        parts.push((pending_or, format!("{column} IS NOT NULL")));
                        pending_or = false;
                    }
                    _ => {}
                }
            }
        }
        join_clauses(&parts)
    }
}

fn decapitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// 收集实体的表名与字段列映射，供列名解析使用。
pub fn entity_info(ty: &crate::java::JavaType) -> EntityInfo {
    let table = ty.table_name().unwrap_or_else(|| camel_to_snake(&ty.name));
    let columns = ty
        .fields
        .iter()
        .map(|field| {
            let column = field
                .annotation("TableField")
                .and_then(|a| a.value())
                .or_else(|| field.annotation("TableId").and_then(|a| a.value()))
                .map(str::to_owned)
                .unwrap_or_else(|| camel_to_snake(&field.name));
            (field.name.clone(), column)
        })
        .collect();
    EntityInfo { table, columns }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn entities() -> HashMap<String, EntityInfo> {
        let mut map = HashMap::new();
        map.insert(
            "User".into(),
            EntityInfo {
                table: "t_user".into(),
                columns: vec![
                    ("name".into(), "user_name".into()),
                    ("age".into(), "age".into()),
                    ("status".into(), "status".into()),
                ],
            },
        );
        map
    }

    #[test]
    fn renders_lambda_query_with_toggles_and_order() {
        let source = r#"
class UserService {
    void list(boolean active, String keyword) {
        LambdaQueryWrapper<User> wrapper = Wrappers.lambdaQuery();
        if (active) {
            wrapper.eq(User::getStatus, 1);
        }
        wrapper.like(StringUtils.isNotBlank(keyword), User::getName, keyword)
               .ge(User::getAge, 18)
               .orderByDesc(User::getAge)
               .last("LIMIT 10");
        userMapper.selectList(wrapper);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        assert_eq!(chains.len(), 1);
        let chain = &chains[0];
        assert_eq!(chain.kind, "select");
        assert_eq!(chain.entity, "User");
        assert_eq!(chain.toggles.len(), 2);
        let all = render(chain, &entities(), &HashSet::new());
        assert!(all.sql.starts_with("SELECT *\nFROM t_user"));
        assert!(all.sql.contains("user_name LIKE ?"));
        assert!(all.sql.contains("status = ?"));
        assert!(all.sql.contains("age >= ?"));
        assert!(all.sql.contains("ORDER BY age DESC"));
        assert!(all.sql.ends_with("LIMIT 10"));
        assert_eq!(all.params.len(), 3);

        // 关闭条件开关后对应子句应从 SQL 中移除。
        let disabled: HashSet<String> = chain.toggles.iter().map(|t| t.id.clone()).collect();
        let none = render(chain, &entities(), &disabled);
        assert!(!none.sql.contains("status"));
        assert!(!none.sql.contains("LIKE"));
        assert!(none.sql.contains("age >= ?"));
    }

    #[test]
    fn renders_update_wrapper_with_set_and_where() {
        let source = r#"
class UserService {
    void rename(Long id, String name) {
        LambdaUpdateWrapper<User> wrapper = new LambdaUpdateWrapper<>();
        wrapper.eq(User::getStatus, 1).set(User::getName, name);
        userMapper.update(null, wrapper);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        let chain = &chains[0];
        assert_eq!(chain.kind, "update");
        let result = render(chain, &entities(), &HashSet::new());
        assert_eq!(
            result.sql,
            "UPDATE t_user\nSET user_name = ?\nWHERE status = ?"
        );
        assert_eq!(result.params.len(), 2);
    }

    #[test]
    fn renders_query_wrapper_string_columns_and_nested_or() {
        let source = r#"
class UserService {
    void search(String name, int status) {
        QueryWrapper<User> qw = new QueryWrapper<>();
        qw.eq("user_name", name)
          .and(w -> w.ne("status", 0).or().isNull("status"))
          .isNotNull("age")
          .in("age", java.util.Arrays.asList(18, 20));
        userMapper.selectList(qw);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        let chain = &chains[0];
        let result = render(chain, &entities(), &HashSet::new());
        assert!(result.sql.contains("user_name = ?"));
        assert!(result.sql.contains("(status <> ? OR status IS NULL)"));
        assert!(result.sql.contains("age IS NOT NULL"));
        assert!(result.sql.contains("age IN (?)"));
        assert_eq!(result.params.len(), 3);
    }

    #[test]
    fn renders_delete_wrapper_and_warns_without_where() {
        let source = r#"
class UserService {
    void purge() {
        QueryWrapper<User> qw = new QueryWrapper<>();
        userMapper.delete(qw);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        let chain = &chains[0];
        assert_eq!(chain.kind, "delete");
        let result = render(chain, &entities(), &HashSet::new());
        assert_eq!(result.sql, "DELETE FROM t_user");
        assert!(result.warnings.iter().any(|w| w.contains("WHERE")));
    }

    #[test]
    fn chain_json_round_trip_keeps_toggles() {
        let source = r#"
class UserService {
    void list(boolean active) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(active, User::getStatus, 1);
        userMapper.selectList(wrapper);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        let json = chains[0].to_json();
        let restored = Chain::from_json(&json).unwrap();
        assert_eq!(restored.toggles.len(), 1);
        let disabled: HashSet<String> = HashSet::from([restored.toggles[0].id.clone()]);
        let result = render(&restored, &entities(), &disabled);
        assert!(!result.sql.contains("status"));
    }

    #[test]
    fn same_variable_name_in_two_methods_stays_separate() {
        let source = r#"
class UserService {
    void listA(String name) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getName, name);
        userMapper.selectList(wrapper);
    }
    void removeB(Long id) {
        LambdaQueryWrapper<User> wrapper = new LambdaQueryWrapper<>();
        wrapper.eq(User::getId, id);
        userMapper.delete(wrapper);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        assert_eq!(chains.len(), 2, "两个方法里的同名 wrapper 应各成一条链");
        assert_ne!(chains[0].id, chains[1].id, "链 id 必须带行号区分");
        assert_eq!(chains[0].kind, "select");
        assert_eq!(chains[1].kind, "delete");
        let first: Vec<_> = chains[0].calls.iter().map(|c| c.method.as_str()).collect();
        let second: Vec<_> = chains[1].calls.iter().map(|c| c.method.as_str()).collect();
        assert_eq!(first, ["eq"]);
        assert_eq!(second, ["eq"]);
        let disabled = HashSet::new();
        let a = render(&chains[0], &entities(), &disabled);
        let b = render(&chains[1], &entities(), &disabled);
        assert!(a.sql.contains("user_name = ?") && !a.sql.contains("age"));
        assert!(b.sql.contains("id = ?"));
        assert_eq!(b.statement_kind, "delete");
    }

    #[test]
    fn select_with_class_and_predicate_is_not_treated_as_toggle() {
        let source = r#"
class UserService {
    void list() {
        QueryWrapper<User> wrapper = new QueryWrapper<>();
        wrapper.select(User.class, i -> true).eq("status", 1);
        userMapper.selectList(wrapper);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        let chain = &chains[0];
        assert!(
            chain.toggles.is_empty(),
            "select(Class, Predicate) 不应生成条件开关"
        );
        let result = render(chain, &entities(), &HashSet::new());
        assert!(result.sql.starts_with("SELECT *"), "SQL: {}", result.sql);
        assert!(result.sql.contains("status = ?"));
    }

    #[test]
    fn nested_condition_chain_stays_in_its_own_method() {
        let source = r#"
class UserService {
    void one() {
        LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();
        w.eq(User::getName, "a");
        userMapper.selectList(w);
    }
    void two() {
        LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();
        w.ne(User::getName, "b");
        userMapper.update(null, w);
    }
}
"#;
        let chains = analyze(source, "/project/UserService.java");
        assert_eq!(chains.len(), 2);
        assert_eq!(chains[0].calls.len(), 1);
        assert_eq!(chains[1].calls.len(), 1);
        assert_eq!(chains[1].kind, "update");
    }
}
