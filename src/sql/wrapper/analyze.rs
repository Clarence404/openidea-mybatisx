//! 源码变成调用链。
use crate::sql::wrapper::chain::{Call, Chain, Toggle};
use crate::sql::wrapper::source::{
    Consumer, HARMLESS, Origin, PLUS_METHODS, RawCall, WRAPPER_METHODS, assigned_variable,
    chain_calls, consumer_method_kind, enclosing_block, enclosing_call, enclosing_ifs,
    find_declarations, find_origins, ident_char, in_loop_or_switch, lambda_calls, method_owner,
    origin_at, split_spans, statement_end, strip_comments, words,
};
use crate::syntax::text::{find_matching, mask_java, skip_ws};
use std::collections::{HashMap, HashSet};

/// 解析一段 Java 源码中的所有 Wrapper：赋给变量的、直接写在参数里的
/// `selectList(new LambdaQueryWrapper<>().eq(…))`，以及 `service.lambdaQuery().eq(…).list()`。
pub fn analyze(text: &str, path: &str) -> Vec<Chain> {
    let masked = mask_java(text);
    let source = Source {
        text,
        masked: &masked,
        path,
    };
    let mut chains = Vec::new();
    let mut used = HashSet::new();
    let decls = find_declarations(&masked);
    let origins = find_origins(&masked);
    let block_end = |at: usize| enclosing_block(&masked, at).1;
    // 声明了类型的变量：`LambdaQueryWrapper<User> w = …;`
    for decl in &decls {
        let scope_end = block_end(decl.at);
        let origin = decl.value.and_then(|at| origin_at(&masked, at));
        // 声明时没有值、后面才 `w = new …`：由那些赋值各成一条链。
        let assigned_later = origins.iter().any(|o| {
            decl.at < o.at
                && o.at < scope_end
                && assigned_variable(&masked, o.at).as_deref() == Some(&decl.var)
        });
        let value = decl
            .value
            .map(|at| {
                text[at..statement_end(&masked, at)]
                    .trim_end_matches(';')
                    .trim()
            })
            .filter(|value| *value != "null");
        if value.is_none() && assigned_later {
            continue;
        }
        let mut builder = ChainBuilder::new(&source, decl.at);
        let mut calls = Vec::new();
        let mut from = decl.value.unwrap_or(decl.at + decl.wrapper_type.len());
        if let Some(origin) = &origin {
            used.insert(origin.at);
            from = origin.end;
            calls = chain_calls(&masked, from).0;
            builder.constructor(origin);
        } else if let Some(value) = value {
            let value = abbreviate(value);
            builder.note(tr!(
                "{} 来自 {value}，那里已有的条件看不到",
                "{} comes from {value}. The conditions set there are not shown",
                decl.var
            ));
        }
        let consumer = builder.variable(&decl.var, from, scope_end, &mut calls);
        if calls.is_empty() && consumer.is_none() {
            continue;
        }
        let entity = decl.entity.clone().or_else(|| origin?.entity);
        chains.push(builder.build(
            decl.var.clone(),
            (decl.wrapper_type, decl.kind),
            entity,
            consumer,
            calls,
        ));
    }
    for origin in origins {
        if used.contains(&origin.at) {
            continue;
        }
        let (mut calls, terminal) = chain_calls(&masked, origin.end);
        let mut builder = ChainBuilder::new(&source, origin.at);
        builder.constructor(&origin);
        let (label, consumer) = if let Some(name) = origin.fluent {
            let start = crate::syntax::text::after_last(&masked[..origin.at], |c| {
                !(ident_char(c) || c == '.')
            });
            let consumer = match terminal {
                Some(call) => builder.consumer(&call.method, &call.args, ""),
                None => assigned_variable(&masked, start).and_then(|var| {
                    let scope_end = block_end(origin.at);
                    builder.variable(&var, origin.end, scope_end, &mut calls)
                }),
            };
            // `query()`、`update()` 这样的名字太常见，要像 MyBatis-Plus 的用法才算。
            let plus = calls
                .iter()
                .any(|call| WRAPPER_METHODS.contains(&&*call.method));
            if !name.starts_with("lambda") && (!plus || consumer.is_none()) {
                continue;
            }
            // `lambdaQuery()` 后面没有 `list()` 之类的，也是一条完整的查询条件。
            let label = match &consumer {
                Some(consumer) => format!("{name}().{}()", consumer.method),
                None => format!("{name}()"),
            };
            (label, consumer)
        } else if let Some(var) = assigned_variable(&masked, origin.at) {
            // `var w = new …` 或先声明后赋值；后者的作用域是声明所在的块。
            let scope_end = decls
                .iter()
                .filter(|decl| decl.var == var && decl.at < origin.at)
                .map(|decl| block_end(decl.at))
                .find(|end| origin.at < *end)
                .unwrap_or_else(|| block_end(origin.at));
            let consumer = builder.variable(&var, origin.end, scope_end, &mut calls);
            (var, consumer)
        } else if let Some((method, open)) = enclosing_call(&masked, origin.at) {
            let args = find_matching(&masked, open, '(', ')')
                .map(|close| split_spans(&masked, open + 1, close))
                .unwrap_or_default();
            let consumer = builder.consumer(&method, &args, "");
            if consumer.is_none() {
                builder.passed_to(&method);
            }
            (format!("{method}(…)"), consumer)
        } else {
            (origin.wrapper_type.to_owned(), None)
        };
        if calls.is_empty() && label == origin.wrapper_type {
            continue;
        }
        chains.push(builder.build(
            label,
            (origin.wrapper_type, origin.kind),
            origin.entity,
            consumer,
            calls,
        ));
    }
    chains.sort_by_key(|chain| chain.line);
    chains
}

pub struct Source<'a> {
    text: &'a str,
    masked: &'a str,
    path: &'a str,
}

/// 收集一条链的开关和说明。
pub struct ChainBuilder<'a> {
    source: &'a Source<'a>,
    /// Wrapper 创建的位置；这之前的 `if` 包着整条查询，不是取舍。
    at: usize,
    toggles: Vec<Toggle>,
    /// 同一个 `if` 只给一个开关。
    ifs: HashMap<usize, String>,
    notes: Vec<String>,
}

impl<'a> ChainBuilder<'a> {
    fn new(source: &'a Source<'a>, at: usize) -> Self {
        Self {
            source,
            at,
            toggles: Vec::new(),
            ifs: HashMap::new(),
            notes: Vec::new(),
        }
    }

    fn note(&mut self, text: String) {
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    fn arg(&self, span: (usize, usize)) -> String {
        strip_comments(&self.source.text[span.0..span.1])
            .trim()
            .to_owned()
    }

    /// `new QueryWrapper<>(user)`：实体里不为空的字段也是条件。
    fn constructor(&mut self, origin: &Origin) {
        for span in &origin.args {
            let arg = self.arg(*span);
            let class = arg.to_ascii_lowercase();
            if class.ends_with("class") || class.ends_with("clazz") || arg == "null" {
                continue;
            }
            self.note(tr!(
                "{arg} 里不为空的字段也会成为条件，这里没有显示",
                "The fields of {arg} that are not null become conditions too. They are not shown"
            ));
            return;
        }
    }

    fn passed_to(&mut self, method: &str) {
        self.note(tr!(
            "还传给了 {method}(…)，那里加的条件或自己写的 SQL 看不到",
            "It is also passed to {method}(…). What that method adds is not shown"
        ));
    }

    /// 认出执行 Wrapper 的方法；`wrapper` 是 Wrapper 变量名，用来分清哪个参数是实体。
    fn consumer(
        &mut self,
        method: &str,
        args: &[(usize, usize)],
        wrapper: &str,
    ) -> Option<Consumer> {
        let kind = consumer_method_kind(method)?;
        if !PLUS_METHODS.contains(&method) {
            self.passed_to(method);
        }
        let entity = args.first().map(|span| self.arg(*span)).filter(|arg| {
            kind == "update"
                && !["", "null", wrapper].contains(&arg.as_str())
                && !arg.contains("Wrapper")
        });
        Some(Consumer {
            method: method.to_owned(),
            kind,
            entity,
        })
    }

    /// 收集变量在作用域里的调用，返回它最后交给的方法。
    fn variable(
        &mut self,
        var: &str,
        from: usize,
        to: usize,
        calls: &mut Vec<RawCall>,
    ) -> Option<Consumer> {
        let masked = self.source.masked;
        let mut consumer = None;
        let mut resume = from;
        for at in words(masked, var, from, to) {
            if at < resume {
                continue;
            }
            let end = at + var.len();
            let after = skip_ws(masked, end);
            let rest = &masked[after..];
            if rest.starts_with('=') && !rest.starts_with("==") {
                let value = skip_ws(masked, after + 1);
                // `w = w.eq(…)` 还是同一个 Wrapper。
                if words(masked, var, value, statement_end(masked, value)).next() == Some(value) {
                    continue;
                }
                // 换成了新的 Wrapper：同一层里到此为止，分支里的只跳过那个分支。
                let block = enclosing_block(masked, at).1;
                if block >= to {
                    break;
                }
                // 自己在 `if` 里、它在同一个 `if` 的 `else` 里：两边本来就只走一边。
                let own = enclosing_ifs(masked, 0, self.at);
                let other = enclosing_ifs(masked, 0, at);
                let exclusive = own
                    .iter()
                    .any(|(start, _, holds)| other.iter().any(|o| o.0 == *start && o.2 != *holds));
                if !exclusive {
                    self.note(tr!(
                        "{var} 在某个分支里换成了新的 Wrapper，那个分支另成一条",
                        "One branch assigns a new wrapper to {var}. That branch is listed separately"
                    ));
                }
                resume = block;
            } else if rest.starts_with('.') {
                let (found, terminal) = chain_calls(masked, end);
                calls.extend(found);
                // `var q = service.lambdaQuery(); q.eq(…); q.list();`
                if let Some(call) = terminal
                    && consumer.is_none()
                    && PLUS_METHODS.contains(&&*call.method)
                {
                    consumer = self.consumer(&call.method, &call.args, "");
                }
            } else if rest.starts_with([',', ')'])
                && let Some((method, open)) = enclosing_call(masked, at)
            {
                let args = find_matching(masked, open, '(', ')')
                    .map(|close| split_spans(masked, open + 1, close))
                    .unwrap_or_default();
                if consumer_method_kind(&method).is_none() {
                    if !HARMLESS.contains(&method.as_str()) {
                        self.passed_to(&method);
                    }
                } else if consumer.is_none() {
                    consumer = self.consumer(&method, &args, var);
                }
            }
        }
        consumer
    }

    fn toggle(&mut self, label: &str, kind: &str) -> String {
        let id = format!("t{}", self.toggles.len());
        self.toggles.push(Toggle {
            id: id.clone(),
            label: label.to_owned(),
            kind: kind.to_owned(),
        });
        id
    }

    /// 整理一次调用：所在的 `if`、布尔守卫参数和 lambda 里的调用。
    fn call(&mut self, raw: RawCall, from: usize) -> Call {
        let Source { text, masked, .. } = *self.source;
        let mut guards = Vec::new();
        for (if_at, condition, holds) in enclosing_ifs(masked, from, raw.start) {
            let id = match self.ifs.get(&if_at) {
                Some(id) => id.clone(),
                None => {
                    let label = format!("if ({})", text[condition.0..condition.1].trim());
                    let id = self.toggle(&label, "if");
                    self.ifs.insert(if_at, id.clone());
                    id
                }
            };
            guards.push((id, holds));
        }
        if in_loop_or_switch(masked, from, raw.start) {
            self.note(tr!(
                "循环或 switch 里的条件只按执行一次显示",
                "Conditions inside a loop or switch are shown as if they ran once"
            ));
        }
        let mut spans = raw.args;
        spans.retain(|span| !self.arg(*span).is_empty());
        let args: Vec<String> = spans.iter().map(|span| self.arg(*span)).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if takes_guard(&raw.method, &args) {
            // 写死的 true 没有取舍。
            if args[0] != "true" {
                let id = self.toggle(args[0], "cond");
                guards.push((id, true));
            }
            spans.remove(0);
        }
        let nested = match spans.as_slice() {
            [span] if matches!(&*raw.method, "and" | "or" | "nested" | "not" | "func") => {
                lambda_calls(masked, *span)
                    .map(|(body, calls)| calls.into_iter().map(|c| self.call(c, body)).collect())
            }
            _ => None,
        };
        Call {
            args: spans.iter().map(|span| self.arg(*span)).collect(),
            method: raw.method,
            guards,
            nested,
        }
    }

    fn build(
        mut self,
        variable: String,
        (wrapper_type, kind): (&str, &'static str),
        entity: Option<String>,
        consumer: Option<Consumer>,
        raw: Vec<RawCall>,
    ) -> Chain {
        let Source {
            text, masked, path, ..
        } = *self.source;
        let from = self.at;
        // `new LambdaQueryWrapper<>()` 没写实体时，看条件里的 `User::getName`。
        let entity = entity.or_else(|| {
            raw.iter()
                .flat_map(|call| &call.args)
                .find_map(|span| method_owner(&masked[span.0..span.1]))
        });
        let calls: Vec<Call> = raw.into_iter().map(|call| self.call(call, from)).collect();
        if entity.is_none() {
            self.note(tr!(
                "看不出查的是哪个实体，表名用 entity 代替",
                "The entity is unknown, so \"entity\" stands for the table name"
            ));
        }
        let kind = if calls
            .iter()
            .any(|c| matches!(&*c.method, "set" | "setSql" | "setIncrBy" | "setDecrBy"))
        {
            "update"
        } else {
            consumer.as_ref().map_or(kind, |c| c.kind)
        };
        let updated = consumer.as_ref().and_then(|c| c.entity.clone());
        if let Some(entity) = &updated {
            self.note(tr!(
                "SET 里还有 {entity} 不为空的字段，这里没有显示",
                "SET also gets the fields of {entity} that are not null. They are not shown"
            ));
        }
        Chain {
            // 位置加入 id，避免同名或同一行的 Wrapper 生成重复键。
            id: format!("{path}#{variable}:{from}"),
            path: path.to_owned(),
            variable,
            wrapper_type: wrapper_type.to_owned(),
            kind: kind.to_owned(),
            entity: entity.unwrap_or_else(|| "Entity".into()),
            line: crate::syntax::text::line_of(text, from),
            toggles: self.toggles,
            calls,
            sets_entity: updated.is_some(),
            // `exists(w)` 也是先查数量。
            counts: consumer
                .is_some_and(|c| matches!(&*c.method, "selectCount" | "count" | "exists")),
            notes: self.notes,
        }
    }
}

pub fn abbreviate(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 40 {
        return text;
    }
    text.chars().take(40).chain(['…']).collect()
}

pub fn is_column(arg: &str) -> bool {
    (arg.contains("::") && !arg.contains("->")) || arg.starts_with('"')
}

/// 第一个参数是不是「条件在前」重载的布尔守卫。
pub fn takes_guard(method: &str, args: &[&str]) -> bool {
    let [first, rest @ ..] = args else {
        return false;
    };
    let lambda = |arg: &str| arg.contains("->") || arg.contains("::");
    // 首个参数是列引用或 SQL 文本时，它不是条件。
    let plain = !is_column(first);
    match method {
        "or" if rest.is_empty() => !lambda(first),
        "and" | "or" | "nested" | "not" | "func" => rest.len() == 1,
        "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "eqOrIsNull" | "like" | "notLike"
        | "likeLeft" | "likeRight" | "notLikeLeft" | "notLikeRight" | "eqSql" | "gtSql"
        | "geSql" | "ltSql" | "leSql" | "inSql" | "notInSql" | "setIncrBy" | "setDecrBy" => {
            plain && rest.len() == 2
        }
        "between" | "notBetween" => plain && rest.len() == 3,
        "isNull" | "isNotNull" => plain && rest.len() == 1,
        "set" => plain && (rest.len() == 2 || rest.len() == 3),
        "in" | "notIn" => plain && (rest.len() == 2 || rest.first().is_some_and(|a| is_column(a))),
        "select" | "groupBy" | "orderByAsc" | "orderByDesc" => {
            plain && rest.first().is_some_and(|a| is_column(a))
        }
        "orderBy" => rest.len() >= 2,
        "apply" | "exists" | "notExists" | "having" | "setSql" | "last" | "first" | "comment" => {
            plain && rest.first().is_some_and(|a| a.starts_with('"'))
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "analyze_tests.rs"]
mod tests;
