//! 调用链变成 SQL。
use crate::sql::wrapper::chain::{Call, Chain};
use crate::sql::wrapper::entity::{EntityInfo, camel_to_underline};
use crate::sql::wrapper::source::ident_char;
use crate::syntax::text::mask_java;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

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

/// 一段 SQL 和它里面 `?` 对应的参数，拼接时一起移动，顺序才对得上。
#[derive(Clone, Debug, Default)]
pub struct Fragment {
    sql: String,
    params: Vec<Value>,
}

impl Fragment {
    fn raw(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            params: Vec::new(),
        }
    }

    fn push(&mut self, text: &str, other: &Fragment) {
        self.sql.push_str(text);
        self.sql.push_str(&other.sql);
        self.params.extend(other.params.iter().cloned());
    }

    fn list(&mut self, head: &str, items: &[Fragment], separator: &str) {
        for (index, item) in items.iter().enumerate() {
            self.push(if index == 0 { head } else { separator }, item);
        }
    }
}

/// 一个 Wrapper 里收集到的各个子句。
#[derive(Default)]
pub struct Clauses {
    distinct: bool,
    columns: Vec<String>,
    sets: Vec<Fragment>,
    conditions: Vec<(bool, Fragment)>,
    pending_or: bool,
    group: Vec<String>,
    having: Vec<Fragment>,
    order: Vec<String>,
    first: Option<Fragment>,
    last: Option<Fragment>,
    comment: Option<String>,
}

impl Clauses {
    fn condition(&mut self, fragment: Fragment) {
        let or = std::mem::take(&mut self.pending_or);
        self.conditions.push((or, fragment));
    }

    fn joined(&self) -> Fragment {
        let mut out = Fragment::default();
        for (index, (or, clause)) in self.conditions.iter().enumerate() {
            let joint = match (index, or) {
                (0, _) => "",
                (_, true) => " OR ",
                (_, false) => " AND ",
            };
            out.push(joint, clause);
        }
        out
    }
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
        .unwrap_or_else(|| camel_to_underline(&chain.entity));
    let mut builder = Builder {
        entity,
        disabled,
        warnings: chain.notes.clone(),
        skipped: Vec::new(),
    };
    if entity.is_none() && chain.entity != "Entity" {
        builder.warn(tr!(
            "没有找到实体 {} 的源码，表名和列名是按命名规则推断的，也看不出有没有逻辑删除",
            "The source of {} was not found. The table and column names are inferred, and logical deletion is unknown",
            chain.entity
        ));
    }
    if let Some(parent) = entity.and_then(|info| info.unread_parent.as_ref()) {
        builder.warn(tr!(
            "没有读取父类 {parent}：它的字段可能有自定义列名或逻辑删除条件",
            "The superclass {parent} was not read. Its fields may have other column names or a logical-delete condition"
        ));
    }
    let mut clauses = Clauses::default();
    builder.calls(&chain.calls, &mut clauses);
    let mut wanted = clauses.joined();
    let filtered = !wanted.sql.is_empty();
    let logic = entity.and_then(|info| info.logic_delete.as_ref());
    if let Some(logic) = logic {
        // MyBatis-Plus 把逻辑删除放在最前面，自己的条件整体加括号。
        let mut full = Fragment::raw(if logic.normal == "NULL" {
            format!("{} IS NULL", logic.column)
        } else {
            format!("{} = {}", logic.column, logic.normal)
        });
        if filtered {
            full.push(" AND (", &wanted);
            full.sql.push(')');
        }
        wanted = full;
        if logic.defaults {
            builder.warn(tr!(
                "逻辑删除按默认的 0 / 1 显示；配置里改过 logic-delete-value 的以配置为准",
                "Logical deletion is shown with the default values 0 and 1. The global configuration may use others"
            ));
        }
    }
    let mut out = Fragment::default();
    match chain.kind.as_str() {
        "update" => {
            out.sql = format!("UPDATE {table}");
            out.list("\nSET ", &clauses.sets, ", ");
            if clauses.sets.is_empty() && !chain.sets_entity {
                builder.warn(tr!(
                    "UpdateWrapper 没有调用 set(...)，UPDATE 缺少 SET 子句",
                    "The UpdateWrapper never calls set(...), so the UPDATE has no SET"
                ));
            }
            if !filtered {
                builder.warn(tr!(
                    "UPDATE 缺少 WHERE 条件，会更新整张表",
                    "The UPDATE has no WHERE and changes the whole table"
                ));
            }
        }
        "delete" => {
            out.sql = match logic {
                Some(logic) => format!("UPDATE {table}\nSET {} = {}", logic.column, logic.deleted),
                None => format!("DELETE FROM {table}"),
            };
            if !filtered {
                builder.warn(tr!(
                    "DELETE 缺少 WHERE 条件，会删除整张表",
                    "The DELETE has no WHERE and empties the whole table"
                ));
            }
        }
        _ => {
            if let Some(first) = &clauses.first {
                out.push("", first);
                out.sql.push('\n');
            }
            let columns = if clauses.columns.is_empty() {
                "*".to_owned()
            } else {
                clauses.columns.join(", ")
            };
            let distinct = if clauses.distinct { "DISTINCT " } else { "" };
            out.sql.push_str(&if chain.counts {
                format!("SELECT COUNT({distinct}{columns})")
            } else {
                format!("SELECT {distinct}{columns}")
            });
            out.sql.push_str(&format!("\nFROM {table}"));
        }
    }
    if !wanted.sql.is_empty() {
        out.push("\nWHERE ", &wanted);
    }
    let raw = |items: &[String]| items.iter().map(Fragment::raw).collect::<Vec<_>>();
    out.list("\nGROUP BY ", &raw(&clauses.group), ", ");
    out.list("\nHAVING ", &clauses.having, " AND ");
    out.list("\nORDER BY ", &raw(&clauses.order), ", ");
    if let Some(last) = &clauses.last {
        out.push("\n", last);
    }
    if let Some(comment) = &clauses.comment {
        out.sql.push_str(&format!("\n/*{comment}*/"));
    }
    for (index, param) in out.params.iter_mut().enumerate() {
        param["index"] = json!(index + 1);
    }
    RenderResult {
        sql: out.sql.trim().to_owned(),
        params: out.params,
        warnings: builder.warnings,
        skipped: builder.skipped,
        statement_kind: chain.kind.clone(),
    }
}

pub struct Builder<'a> {
    entity: Option<&'a EntityInfo>,
    disabled: &'a HashSet<String>,
    warnings: Vec<String>,
    skipped: Vec<String>,
}

impl Builder<'_> {
    fn skip(&mut self, method: &str) {
        if !self.skipped.iter().any(|item| item == method) {
            self.skipped.push(method.to_owned());
        }
    }

    fn warn(&mut self, text: String) {
        if !self.warnings.contains(&text) {
            self.warnings.push(text);
        }
    }

    /// 依次处理调用，结果放进 `out`；看不懂的记进 `skipped`。
    fn calls(&mut self, calls: &[Call], out: &mut Clauses) {
        for call in calls {
            let active = call
                .guards
                .iter()
                .all(|(toggle, holds)| self.disabled.contains(toggle) != *holds);
            if active && self.call(call, out).is_none() {
                self.skip(&call.method);
            }
        }
    }

    /// `None` 表示这次调用没有看懂。
    fn call(&mut self, call: &Call, out: &mut Clauses) -> Option<()> {
        let method = call.method.as_str();
        let args: Vec<&str> = call.args.iter().map(String::as_str).collect();
        let arg = |index: usize| args.get(index).copied();
        match method {
            "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "like" | "notLike" | "likeLeft"
            | "likeRight" | "notLikeLeft" | "notLikeRight" => {
                let column = self.column(arg(0)?)?;
                let operator = match method {
                    "eq" => "=",
                    "ne" => "<>",
                    "gt" => ">",
                    "ge" => ">=",
                    "lt" => "<",
                    "le" => "<=",
                    _ if method.starts_with("not") => "NOT LIKE",
                    _ => "LIKE",
                };
                // 参数里填的是值本身，`%` 由 MyBatis-Plus 加。
                let note = match method {
                    "like" | "notLike" => tr!("{method}：前后加 %", "{method}: % on both sides"),
                    "likeLeft" | "notLikeLeft" => {
                        tr!("{method}：前面加 %", "{method}: % in front")
                    }
                    "likeRight" | "notLikeRight" => {
                        tr!("{method}：后面加 %", "{method}: % at the end")
                    }
                    _ => method.to_owned(),
                };
                let value = param(&column, arg(1)?, &note);
                out.condition(Fragment {
                    sql: format!("{column} {operator} ?"),
                    params: vec![value],
                });
            }
            "between" | "notBetween" => {
                let column = self.column(arg(0)?)?;
                let params = vec![
                    param(&column, arg(1)?, "between-low"),
                    param(&column, arg(2)?, "between-high"),
                ];
                let not = if method == "between" { "" } else { "NOT " };
                out.condition(Fragment {
                    sql: format!("{column} {not}BETWEEN ? AND ?"),
                    params,
                });
            }
            "in" | "notIn" => {
                let column = self.column(arg(0)?)?;
                arg(1)?;
                // 只有一个值时多半是集合，`?` 代表它的全部元素。
                let params: Vec<_> = args[1..]
                    .iter()
                    .map(|value| param(&column, value, method))
                    .collect();
                let not = if method == "in" { "" } else { "NOT " };
                out.condition(Fragment {
                    sql: format!("{column} {not}IN ({})", vec!["?"; params.len()].join(", ")),
                    params,
                });
            }
            "eqSql" | "gtSql" | "geSql" | "ltSql" | "leSql" | "inSql" | "notInSql" => {
                let column = self.column(arg(0)?)?;
                let inner = self.sql_text(method, arg(1)?, &[])?;
                let operator = match method {
                    "eqSql" => "=",
                    "gtSql" => ">",
                    "geSql" => ">=",
                    "ltSql" => "<",
                    "leSql" => "<=",
                    "inSql" => "IN",
                    _ => "NOT IN",
                };
                let mut fragment = Fragment::default();
                fragment.push(&format!("{column} {operator} ("), &inner);
                fragment.sql.push(')');
                out.condition(fragment);
            }
            "isNull" | "isNotNull" => {
                let column = self.column(arg(0)?)?;
                let not = if method == "isNull" { "" } else { "NOT " };
                out.condition(Fragment::raw(format!("{column} IS {not}NULL")));
            }
            "apply" => {
                let fragment = self.sql_text(method, arg(0)?, &args[1..])?;
                if fragment.sql.matches('?').count() > fragment.params.len() {
                    self.warn(tr!("apply(...) 内的 ? 占位符不会自动计数，请检查参数顺序", "The ? placeholders inside apply(...) are not counted. Check the order of the parameters"));
                }
                out.condition(fragment);
            }
            "exists" | "notExists" => {
                let inner = self.sql_text(method, arg(0)?, &args[1..])?;
                let not = if method == "exists" { "" } else { "NOT " };
                let mut fragment = Fragment::default();
                fragment.push(&format!("{not}EXISTS ("), &inner);
                fragment.sql.push(')');
                out.condition(fragment);
            }
            "or" if args.is_empty() => out.pending_or = true,
            "or" | "and" | "nested" | "not" => {
                let mut inner = Clauses::default();
                self.calls(call.nested.as_ref()?, &mut inner);
                // 排序、分组写在括号里没有意义，MyBatis-Plus 会生成错误的 SQL。
                if !(inner.order.is_empty() && inner.group.is_empty() && inner.last.is_none()) {
                    self.skip(&format!("{method} → orderBy / groupBy / last"));
                }
                let conditions = inner.joined();
                if conditions.sql.is_empty() {
                    self.warn(tr!(
                        "{method}(…) 里没有成立的条件，这一段没有写进 SQL；MyBatis-Plus 运行时可能因此报错",
                        "No condition inside {method}(…) applies, so it is left out. MyBatis-Plus may fail at run time"
                    ));
                    return Some(());
                }
                // `or().and(w -> …)` 里后写的 and 说了算。
                out.pending_or = method == "or" || (out.pending_or && method != "and");
                let mut fragment = Fragment::default();
                fragment.push(if method == "not" { "NOT (" } else { "(" }, &conditions);
                fragment.sql.push(')');
                out.condition(fragment);
            }
            "func" => self.calls(call.nested.as_ref()?, out),
            "set" => {
                let column = self.column(arg(0)?)?;
                let value = param(&column, arg(1)?, "set");
                out.sets.push(Fragment {
                    sql: format!("{column} = ?"),
                    params: vec![value],
                });
            }
            "setIncrBy" | "setDecrBy" => {
                let column = self.column(arg(0)?)?;
                let sign = if method == "setIncrBy" { '+' } else { '-' };
                let value = arg(1)?;
                out.sets.push(if value.parse::<f64>().is_ok() {
                    Fragment::raw(format!("{column} = {column} {sign} {value}"))
                } else {
                    Fragment {
                        sql: format!("{column} = {column} {sign} ?"),
                        params: vec![param(&column, value, method)],
                    }
                });
            }
            "setSql" => {
                let fragment = self.sql_text(method, arg(0)?, &args[1..])?;
                out.sets.push(fragment);
            }
            "select" => {
                if args
                    .iter()
                    .any(|a| a.ends_with(".class") || a.contains("->"))
                {
                    self.warn(tr!(
                        "select(…) 按条件挑选列，挑出了哪些看不出来，用 * 代替",
                        "select(…) picks the columns with a predicate. They are unknown, so * is shown"
                    ));
                    return Some(());
                }
                // 多次调用时以最后一次为准。
                out.columns = self.columns(&args)?;
            }
            "distinct" => out.distinct = true,
            "groupBy" => out.group.extend(self.columns(&args)?),
            "having" => {
                let fragment = self.sql_text(method, arg(0)?, &args[1..])?;
                out.having.push(fragment);
            }
            "orderByAsc" | "orderByDesc" | "orderBy" => {
                let (direction, columns) = match method {
                    "orderByAsc" => ("ASC", &args[..]),
                    "orderByDesc" => ("DESC", &args[..]),
                    // 布尔守卫已经去掉：orderBy(isAsc, columns...)
                    _ => match arg(0)? {
                        "true" => ("ASC", &args[1..]),
                        "false" => ("DESC", &args[1..]),
                        other => {
                            self.warn(tr!(
                                "orderBy 的方向由 {other} 决定，这里按升序显示",
                                "{other} decides the direction of orderBy. Ascending is shown"
                            ));
                            ("ASC", &args[1..])
                        }
                    },
                };
                for column in self.columns(columns)? {
                    out.order.push(format!("{column} {direction}"));
                }
            }
            // 多次调用时以最后一次为准。
            "last" => out.last = Some(self.sql_text(method, arg(0)?, &[])?),
            "first" => out.first = Some(self.sql_text(method, arg(0)?, &[])?),
            "comment" => out.comment = Some(self.sql_text(method, arg(0)?, &[])?.sql),
            "setEntityClass" => {}
            "setEntity" => {
                let entity = arg(0)?;
                self.warn(tr!(
                    "{entity} 里不为空的字段也会成为条件，这里没有显示",
                    "The fields of {entity} that are not null become conditions too. They are not shown"
                ));
            }
            "clear" => *out = Clauses::default(),
            _ => return None,
        }
        Some(())
    }

    /// 每个参数都是列时返回列名；空的或有一个看不懂就不算。
    fn columns(&self, args: &[&str]) -> Option<Vec<String>> {
        let columns: Option<Vec<_>> = args.iter().map(|arg| self.column(arg)).collect();
        columns.filter(|columns| !columns.is_empty())
    }

    /// 解析列引用：`Entity::getField`、`Entity::field` 或字符串列名。
    fn column(&self, expr: &str) -> Option<String> {
        if let Some((_, method)) = expr.rsplit_once("::") {
            let method = method.trim();
            if !method.chars().all(ident_char) {
                return None;
            }
            let property = method
                .strip_prefix("get")
                .or_else(|| method.strip_prefix("is"))
                .filter(|rest| rest.starts_with(|c: char| !c.is_lowercase()))
                .map(decapitalize)
                .unwrap_or_else(|| method.to_owned());
            let column = match self.entity {
                Some(entity) => entity.column(&property),
                None => camel_to_underline(&property),
            };
            return (!column.is_empty()).then_some(column);
        }
        // 常量、变量里的列名看不到，不猜。
        let text: Option<String> = java_text(expr)?.into_iter().map(Result::ok).collect();
        text.filter(|column| !column.is_empty())
    }

    /// SQL 文本参数：字符串里的 `{0}` 换成 `?`；拼进来的变量也用 `?` 代替并提醒。
    fn sql_text(&mut self, method: &str, expr: &str, values: &[&str]) -> Option<Fragment> {
        let mut out = Fragment::default();
        for piece in java_text(expr)? {
            let text = match piece {
                Ok(text) => text,
                Err(variable) => {
                    self.warn(tr!(
                        "{method}(…) 里拼接的 {variable} 用 ? 代替，运行时是直接写进 SQL 的",
                        "{variable} is concatenated in {method}(…). It is shown as ?, but MyBatis-Plus writes it into the SQL"
                    ));
                    out.push(
                        "?",
                        &Fragment {
                            sql: String::new(),
                            params: vec![param(method, &variable, method)],
                        },
                    );
                    continue;
                }
            };
            let mut rest = text.as_str();
            while let Some(at) = rest.find('{') {
                let placeholder = rest[at + 1..].split_once('}').and_then(|(inner, tail)| {
                    // `{0,jdbcType=…}` 后面的是类型设置。
                    let index: usize = inner.split(',').next()?.trim().parse().ok()?;
                    Some((*values.get(index)?, tail))
                });
                out.sql.push_str(&rest[..at]);
                match placeholder {
                    Some((value, tail)) => {
                        out.sql.push('?');
                        out.params.push(param(method, value, method));
                        rest = tail;
                    }
                    None => {
                        out.sql.push('{');
                        rest = &rest[at + 1..];
                    }
                }
            }
            out.sql.push_str(rest);
        }
        Some(out)
    }
}

pub fn param(column: &str, source: &str, note: &str) -> Value {
    json!({"index": 0, "column": column, "source": source, "note": note})
}

/// Java 的字符串表达式：`"limit " + size` 拆成文本（`Ok`）和拼进去的表达式（`Err`）。
/// 一段文本都没有时返回 `None`。
pub fn java_text(expr: &str) -> Option<Vec<Result<String, String>>> {
    let masked = mask_java(expr);
    let mut pieces = Vec::new();
    let mut depth = 0i32;
    let mut from = 0;
    for (at, ch) in masked.char_indices().chain([(masked.len(), '+')]) {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '+' if depth == 0 => {
                pieces.push(expr[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    let pieces: Vec<_> = pieces
        .into_iter()
        .map(|piece| literal(piece).ok_or_else(|| piece.to_owned()))
        .collect();
    (pieces.iter().any(Result::is_ok) && expr.contains('"')).then_some(pieces)
}

/// 字符串、文本块、字符或整数字面量的内容。
pub fn literal(piece: &str) -> Option<String> {
    if !piece.is_empty() && piece.bytes().all(|b| b.is_ascii_digit()) {
        return Some(piece.to_owned());
    }
    // 字面量遮蔽后是空白；`"a".concat(x)` 不是。
    if !mask_java(piece).trim().is_empty() {
        return None;
    }
    let block = piece
        .strip_prefix("\"\"\"")
        .and_then(|text| text.strip_suffix("\"\"\""))
        .map(str::trim);
    let inner = block.or_else(|| {
        ['"', '\'']
            .iter()
            .find_map(|quote| piece.strip_prefix(*quote)?.strip_suffix(*quote))
    })?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'u' => {
                let code: String = chars.by_ref().skip_while(|c| *c == 'u').take(4).collect();
                out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

pub fn decapitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
