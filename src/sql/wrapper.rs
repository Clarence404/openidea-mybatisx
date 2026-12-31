//! MyBatis-Plus Wrapper 链静态解析：把 LambdaQueryWrapper / QueryWrapper /
//! LambdaUpdateWrapper / UpdateWrapper 的常见调用还原成 SQL 预览（不连数据库）。
//! 看不懂的调用一律列进 `skipped` 或 `warnings`，不让残缺的 SQL 看起来是完整的。
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::syntax::java::JavaType;
use crate::syntax::text::{find_matching, mask_java, skip_ws};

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

/// `word` 在 `[from, to)` 里作为完整单词出现的位置。
fn words<'a>(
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
    logic_delete: Option<LogicDelete>,
    /// 还没读到的父类：它的字段可能有自定义列名或逻辑删除。
    unread_parent: Option<String>,
}

/// `@TableLogic` 字段；值是可以直接写进 SQL 的字面量。
#[derive(Clone, Debug)]
struct LogicDelete {
    column: String,
    normal: String,
    deleted: String,
    /// 注解没写全，用的是 MyBatis-Plus 的默认值。
    defaults: bool,
}

impl EntityInfo {
    /// 实体属性名映射到数据库列名；未知属性按 MyBatis-Plus 的规则推断。
    pub fn column(&self, property: &str) -> String {
        self.columns
            .iter()
            // MyBatis-Plus 查列名时不分大小写：`getURL` 和字段 `url` 对得上。
            .find(|(field, _)| field.eq_ignore_ascii_case(property))
            .map(|(_, column)| column.clone())
            .unwrap_or_else(|| camel_to_underline(property))
    }

    /// 加上一个类自己声明的字段；子类的字段先加，同名时以子类为准。
    pub fn add_fields(&mut self, ty: &JavaType) {
        // `Model` 是 MyBatis-Plus 自己的基类，没有列。
        self.unread_parent = ty
            .superclass
            .clone()
            .filter(|name| !matches!(name.rsplit('.').next(), Some("Model" | "Object")));
        for field in &ty.fields {
            let settings = field.annotation("TableField");
            if settings.and_then(|a| a.arg("exist")) == Some("false")
                || self.columns.iter().any(|(name, _)| *name == field.name)
            {
                continue;
            }
            let column = ["TableId", "TableField"]
                .iter()
                .find_map(|name| {
                    let annotation = field.annotation(name)?;
                    let column = annotation.arg("value")?;
                    // 写成常量的列名看不到内容。
                    annotation
                        .args
                        .contains(&format!("\"{column}\""))
                        .then_some(column)
                })
                .filter(|column| !column.is_empty())
                .map_or_else(|| camel_to_underline(&field.name), str::to_owned);
            if let Some(logic) = field.annotation("TableLogic")
                && self.logic_delete.is_none()
            {
                let given = |key| logic.arg(key).filter(|value| !value.is_empty());
                let literal = |value: &str| {
                    if value.eq_ignore_ascii_case("null") {
                        "NULL".to_owned()
                    } else if field.ty == "String" {
                        format!("'{value}'")
                    } else {
                        value.to_owned()
                    }
                };
                let (normal, deleted) = (given("value"), given("delval"));
                self.logic_delete = Some(LogicDelete {
                    column: column.clone(),
                    normal: literal(normal.unwrap_or("0")),
                    deleted: literal(deleted.unwrap_or("1")),
                    defaults: normal.is_none() || deleted.is_none(),
                });
            }
            self.columns.push((field.name.clone(), column));
        }
    }
}

/// MyBatis-Plus 的命名规则：每个大写字母前都加下划线，`userID` 是 `user_i_d`。
fn camel_to_underline(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if index > 0 && ch.is_uppercase() {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

#[derive(Clone, Debug)]
pub struct Toggle {
    pub id: String,
    /// 条件来源：`if (...)` 的表达式或布尔守卫参数。
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default)]
pub struct Call {
    pub method: String,
    /// 去除布尔守卫参数后的实参文本。
    pub args: Vec<String>,
    /// 什么时候执行：开关 id 与它应处的状态；`else` 里的调用在开关关闭时才执行。
    pub guards: Vec<(String, bool)>,
    /// `and(w -> …)` 的 lambda 里的调用；不是 lambda 或看不懂时没有。
    pub nested: Option<Vec<Call>>,
}

impl Call {
    fn to_json(&self) -> Value {
        json!({
            "method": self.method,
            "args": self.args,
            "guards": self.guards,
            "nested": self.nested.as_ref()
                .map(|calls| calls.iter().map(Call::to_json).collect::<Vec<_>>()),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Call {
            method: value["method"].as_str()?.to_owned(),
            args: strings(&value["args"]),
            guards: serde_json::from_value(value["guards"].clone()).unwrap_or_default(),
            nested: value["nested"]
                .as_array()
                .map(|calls| calls.iter().filter_map(Call::from_json).collect()),
        })
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item.as_str().unwrap_or("").to_owned())
        .collect()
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
    /// 交给了 `selectCount`、`count()` 这类只要数量的方法。
    pub counts: bool,
    /// 更新时还传了实体，SET 不全在 Wrapper 里。
    pub sets_entity: bool,
    /// 从源码里就能看出的、SQL 没有表达出来的内容。
    pub notes: Vec<String>,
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
            "calls": self.calls.iter().map(Call::to_json).collect::<Vec<_>>(),
            "counts": self.counts,
            "setsEntity": self.sets_entity,
            "notes": self.notes,
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let calls = value["calls"]
            .as_array()?
            .iter()
            .filter_map(Call::from_json)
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
            counts: value["counts"].as_bool().unwrap_or(false),
            sets_entity: value["setsEntity"].as_bool().unwrap_or(false),
            notes: strings(&value["notes"]),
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

/// Wrapper 自己的方法。链式查询遇到 `list()`、`stream()` 这类别的方法就到头了。
const WRAPPER_METHODS: &[&str] = &[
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
struct RawCall {
    method: String,
    args: Vec<(usize, usize)>,
    start: usize,
}

/// Wrapper 最后交给的方法，如 `selectList(w)`、`lambdaQuery()….list()`。
struct Consumer {
    method: String,
    kind: &'static str,
    /// 更新时一起传进来的实体，它的字段也会写进 SET。
    entity: Option<String>,
}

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

struct Source<'a> {
    text: &'a str,
    masked: &'a str,
    path: &'a str,
}

/// 收集一条链的开关和说明。
struct ChainBuilder<'a> {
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

fn abbreviate(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 40 {
        return text;
    }
    text.chars().take(40).chain(['…']).collect()
}

/// 去掉参数旁边的注释；字符串里的 `//` 不是注释。
fn strip_comments(text: &str) -> String {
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
fn method_owner(arg: &str) -> Option<String> {
    arg.match_indices("::").find_map(|(at, _)| {
        let owner = arg[..at].rsplit(|c: char| !ident_char(c)).next()?;
        (owner.starts_with(char::is_uppercase)
            && !owner.ends_with("Utils")
            && !matches!(owner, "Objects" | "Optional" | "String"))
        .then(|| owner.to_owned())
    })
}

/// `extends ServiceImpl<UserMapper, User>`、`IService<User>`：不写前缀的 `lambdaQuery()` 查的就是它。
fn service_entity(masked: &str) -> Option<String> {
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

struct Decl {
    var: String,
    wrapper_type: &'static str,
    entity: Option<String>,
    kind: &'static str,
    at: usize,
    /// `=` 后面表达式的起点。
    value: Option<usize>,
}

fn find_declarations(masked: &str) -> Vec<Decl> {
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
struct Origin {
    at: usize,
    /// 创建表达式结束处，后面接着链式调用。
    end: usize,
    wrapper_type: &'static str,
    kind: &'static str,
    entity: Option<String>,
    /// 构造参数；`User.class` 之外的是带着条件的实体。
    args: Vec<(usize, usize)>,
    /// `service.lambdaQuery()` 的方法名：自己就能执行，不用交给 Mapper。
    fluent: Option<&'static str>,
}

fn find_origins(masked: &str) -> Vec<Origin> {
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
fn class_argument(masked: &str, open: usize, close: usize) -> Option<String> {
    let class = masked[open + 1..close].trim().strip_suffix(".class")?;
    Some(class.trim().rsplit('.').next()?.to_owned())
}

/// `at` 处是不是 `new XxxWrapper<…>(…)` 或 `Wrappers.<X>lambdaQuery(…)`。
fn origin_at(masked: &str, at: usize) -> Option<Origin> {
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
fn assigned_variable(masked: &str, at: usize) -> Option<String> {
    let lhs = masked[..at].trim_end().strip_suffix('=')?;
    if lhs.ends_with(['=', '!', '<', '>']) {
        return None;
    }
    let lhs = lhs.trim_end();
    let name = lhs.rsplit(|c: char| !ident_char(c)).next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// `at` 处的表达式是哪个方法的参数：`mapper.selectList(<at>` → `selectList` 和左括号的位置。
fn enclosing_call(masked: &str, at: usize) -> Option<(String, usize)> {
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
fn consumer_method_kind(method: &str) -> Option<&'static str> {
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
const PLUS_METHODS: &[&str] = &[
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
const HARMLESS: &[&str] = &[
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
fn chain_calls(masked: &str, at: usize) -> (Vec<RawCall>, Option<RawCall>) {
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
fn lambda_calls(masked: &str, (from, to): (usize, usize)) -> Option<(usize, Vec<RawCall>)> {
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

/// 按顶层逗号切分实参的区间；空的不算。
fn split_spans(masked: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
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
fn split_args(text: &str, masked: &str, from: usize, to: usize) -> Vec<String> {
    split_spans(masked, from, to)
        .into_iter()
        .map(|(start, end)| text[start..end].trim().to_owned())
        .filter(|arg| !arg.is_empty())
        .collect()
}

/// `at` 处的语句在哪里结束：代码块、`if … else …`，或到分号为止。
fn statement_end(masked: &str, at: usize) -> usize {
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
fn else_branch(masked: &str, at: usize) -> Option<usize> {
    let (word, end) = parse_ident_at(masked, skip_ws(masked, at));
    (word == "else").then(|| skip_ws(masked, end))
}

/// `[from, at)` 里管着 `at` 的 `keyword (…)`：关键字的位置和括号的区间。
fn heads<'a>(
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
fn enclosing_ifs(masked: &str, from: usize, at: usize) -> Vec<(usize, (usize, usize), bool)> {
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

fn in_loop_or_switch(masked: &str, from: usize, at: usize) -> bool {
    ["for", "while", "switch"].iter().any(|keyword| {
        heads(masked, keyword, from, at).any(|(_, head)| at < statement_end(masked, head.1 + 1))
    })
}

fn is_column(arg: &str) -> bool {
    (arg.contains("::") && !arg.contains("->")) || arg.starts_with('"')
}

/// 第一个参数是不是「条件在前」重载的布尔守卫。
fn takes_guard(method: &str, args: &[&str]) -> bool {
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

/// 一段 SQL 和它里面 `?` 对应的参数，拼接时一起移动，顺序才对得上。
#[derive(Clone, Debug, Default)]
struct Fragment {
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
struct Clauses {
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

struct Builder<'a> {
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

fn param(column: &str, source: &str, note: &str) -> Value {
    json!({"index": 0, "column": column, "source": source, "note": note})
}

/// Java 的字符串表达式：`"limit " + size` 拆成文本（`Ok`）和拼进去的表达式（`Err`）。
/// 一段文本都没有时返回 `None`。
fn java_text(expr: &str) -> Option<Vec<Result<String, String>>> {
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
fn literal(piece: &str) -> Option<String> {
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

fn decapitalize(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// 收集实体的表名与字段列映射，供列名解析使用。
pub fn entity_info(ty: &JavaType) -> EntityInfo {
    let name = ty.annotations.iter().find(|a| a.name == "TableName");
    let table = ty
        .table_name()
        .unwrap_or_else(|| camel_to_underline(&ty.name));
    let schema = name.and_then(|a| a.arg("schema")).filter(|s| !s.is_empty());
    let mut info = EntityInfo {
        table: match schema {
            Some(schema) => format!("{schema}.{table}"),
            None => table,
        },
        ..EntityInfo::default()
    };
    info.add_fields(ty);
    info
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
                ..EntityInfo::default()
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

    /// 渲染源码里的每条链，写成一行：`标签 | SQL`。
    fn sql(body: &str) -> Vec<String> {
        let source = format!("class S {{ void m() {{ {body} }} }}");
        analyze(&source, "/S.java")
            .iter()
            .map(|chain| {
                let out = render(chain, &entities(), &HashSet::new());
                assert!(out.skipped.is_empty(), "{:?}", out.skipped);
                format!("{} | {}", chain.variable, out.sql.replace('\n', " "))
            })
            .collect()
    }

    #[test]
    fn wrapper_written_as_an_argument_keeps_its_conditions() {
        // 结果变量 `rows` 不是 Wrapper，后面的 stream() 与查询无关。
        assert_eq!(
            sql(
                "List<User> rows = mapper.selectList(new LambdaQueryWrapper<User>().eq(User::getName, n).orderByDesc(User::getAge)); rows.stream().map(User::getId).toList();"
            ),
            ["selectList(…) | SELECT * FROM t_user WHERE user_name = ? ORDER BY age DESC"]
        );
        assert_eq!(
            sql("mapper.delete(Wrappers.<User>lambdaQuery().eq(User::getAge, 1));"),
            ["delete(…) | DELETE FROM t_user WHERE age = ?"]
        );
        assert_eq!(
            sql(
                "mapper.update(null, new LambdaUpdateWrapper<User>().set(User::getAge, 1).eq(User::getName, n));"
            ),
            ["update(…) | UPDATE t_user SET age = ? WHERE user_name = ?"]
        );
    }

    #[test]
    fn fluent_service_queries_are_found() {
        assert_eq!(
            sql(
                "return userService.lambdaQuery().eq(User::getAge, 1).list().stream().map(User::getName).toList();"
            ),
            ["lambdaQuery().list() | SELECT * FROM t_user WHERE age = ?"]
        );
        assert_eq!(
            sql("lambdaUpdate().eq(User::getAge, 1).remove();"),
            ["lambdaUpdate().remove() | DELETE FROM t_user WHERE age = ?"]
        );
        assert_eq!(
            sql("lambdaQuery().eq(User::getAge, 1).count();"),
            ["lambdaQuery().count() | SELECT COUNT(*) FROM t_user WHERE age = ?"]
        );
    }

    #[test]
    fn conditions_on_the_declaration_and_later_are_joined() {
        assert_eq!(
            sql(
                "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<User>().eq(User::getAge, 1); w.eq(User::getName, n); mapper.selectList(w);"
            ),
            ["w | SELECT * FROM t_user WHERE age = ? AND user_name = ?"]
        );
        assert_eq!(
            sql(
                "var w = Wrappers.lambdaQuery(User.class); w.eq(User::getName, n); mapper.selectOne(w);"
            ),
            ["w | SELECT * FROM t_user WHERE user_name = ?"]
        );
    }

    #[test]
    fn an_if_around_the_whole_query_is_not_a_switch() {
        let source = "class S { void m() { if (ok) { mapper.selectList(new LambdaQueryWrapper<User>().eq(User::getAge, 1)); } } }";
        assert!(analyze(source, "/S.java")[0].toggles.is_empty());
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
