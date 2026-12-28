//! 按方法名生成 SQL：语法与输出对照 MybatisX 的 smartjpa（selectByIdAndAgeAfter…）。
//!
//! 同一套状态机既解析完整方法名，也给出「下一段可以写什么」，所以提示出来的名字一定能生成 SQL。
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use openidea_plugin::providers::{CompletionItem, CompletionKind, Document};
use openidea_plugin::{Error, Project, TextEdit, host};

use crate::java::{JavaType, parse_java};
use crate::project::{find_java_by_name, table_of};
use crate::text::{camel_to_snake, capitalize, line_bounds, mask_java, range};
use crate::xml::{attribute, parse_mapper, tags};

const SELECT: &[&str] = &["select", "get", "look", "find", "list", "search", "query"];
const UPDATE: &[&str] = &["update", "modify", "set"];
const DELETE: &[&str] = &["delete", "del", "cancel"];
const INSERT: &[&str] = &["insert", "add", "new"];
/// 长的在前：`BatchWithAll` 不能先被 `Batch` 截走。
const INSERT_KINDS: &[&str] = &[
    "BatchWithUnion",
    "BatchWithAll",
    "Selective",
    "Batch",
    "All",
];
const SUFFIXES: &[&str] = &[
    "GreaterThanEqual",
    "LessThanEqual",
    "GreaterThan",
    "IgnoreCase",
    "Containing",
    "IsNotNull",
    "StartWith",
    "LessThan",
    "NotNull",
    "NotLike",
    "Between",
    "EndWith",
    "IsNull",
    "Equals",
    "Before",
    "After",
    "NotIn",
    "False",
    "Like",
    "True",
    "Not",
    "Is",
    "In",
];

/// 实体的一个可映射字段。
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub property: String,
    pub column: String,
    pub ty: String,
}

impl Column {
    fn tip(&self) -> String {
        capitalize(&self.property)
    }

    fn placeholder(&self, param: &str) -> String {
        match jdbc_type(&self.ty) {
            Some(jdbc) => format!("#{{{param},jdbcType={jdbc}}}"),
            None => format!("#{{{param}}}"),
        }
    }
}

/// 生成一条语句需要的映射信息。
#[derive(Clone, Debug, Default)]
pub struct Mapping {
    pub entity: String,
    pub entity_fqn: String,
    pub table: String,
    pub columns: Vec<Column>,
    /// `@TableId` 标的主键属性；没有时按 `id`。
    pub key: Option<String>,
    pub result_map: Option<String>,
    /// XML 里已有的全列 `<sql>` 片段 id。
    pub column_list: Option<String>,
    /// 实体文件的 import，用来补 BigDecimal 之类的字段类型。
    pub entity_imports: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Select,
    Count,
    Update,
    Delete,
    Insert,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Start,
    Head(Kind),
    /// selectOne / selectAll 之后：只能接条件或排序。
    Whole,
    AfterResult(Kind),
    ConditionField(Kind),
    AfterField(Kind),
    AfterSuffix(Kind),
    SortField,
    AfterSort,
    AfterDesc,
    End,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Verb(Kind),
    One,
    All,
    Insert(&'static str),
    By,
    OrderBy,
    And,
    Or,
    Desc,
    Field(usize),
    Suffix(&'static str),
}

impl State {
    fn complete(self) -> bool {
        matches!(
            self,
            State::Whole
                | State::AfterResult(Kind::Select)
                | State::AfterField(_)
                | State::AfterSuffix(_)
                | State::AfterSort
                | State::AfterDesc
                | State::Head(Kind::Count)
                | State::End
        )
    }
}

fn next(state: State, columns: &[Column]) -> Vec<(String, Token, State)> {
    let mut out: Vec<(String, Token, State)> = Vec::new();
    let mut push = |text: &str, token: Token, to: State| out.push((text.to_owned(), token, to));
    let fields = |out: &mut dyn FnMut(&str, Token, State), to: State| {
        for (i, column) in columns.iter().enumerate() {
            out(&column.tip(), Token::Field(i), to);
        }
    };
    match state {
        State::Start => {
            for (verbs, kind) in [
                (SELECT, Kind::Select),
                (&["count"][..], Kind::Count),
                (UPDATE, Kind::Update),
                (DELETE, Kind::Delete),
                (INSERT, Kind::Insert),
            ] {
                for verb in verbs {
                    push(verb, Token::Verb(kind), State::Head(kind));
                }
            }
        }
        State::Head(Kind::Select) => {
            push("By", Token::By, State::ConditionField(Kind::Select));
            push("One", Token::One, State::Whole);
            push("All", Token::All, State::Whole);
            fields(&mut push, State::AfterResult(Kind::Select));
        }
        State::Head(Kind::Count) => push("By", Token::By, State::ConditionField(Kind::Count)),
        State::Head(Kind::Delete) => push("By", Token::By, State::ConditionField(Kind::Delete)),
        State::Head(Kind::Update) => {
            push("Selective", Token::Insert("Selective"), State::End);
            fields(&mut push, State::AfterResult(Kind::Update));
        }
        State::Head(Kind::Insert) => {
            for kind in INSERT_KINDS {
                push(kind, Token::Insert(kind), State::End);
            }
        }
        State::Whole => {
            push("By", Token::By, State::ConditionField(Kind::Select));
            push("OrderBy", Token::OrderBy, State::SortField);
        }
        State::AfterResult(kind) => {
            push("By", Token::By, State::ConditionField(kind));
            if kind == Kind::Select {
                push("OrderBy", Token::OrderBy, State::SortField);
            }
            for (i, column) in columns.iter().enumerate() {
                push(
                    &format!("And{}", column.tip()),
                    Token::Field(i),
                    State::AfterResult(kind),
                );
            }
        }
        State::ConditionField(kind) => fields(&mut push, State::AfterField(kind)),
        State::AfterField(kind) | State::AfterSuffix(kind) => {
            if matches!(state, State::AfterField(_)) {
                for suffix in SUFFIXES {
                    push(suffix, Token::Suffix(suffix), State::AfterSuffix(kind));
                }
            }
            push("And", Token::And, State::ConditionField(kind));
            push("Or", Token::Or, State::ConditionField(kind));
            if kind == Kind::Select {
                push("OrderBy", Token::OrderBy, State::SortField);
            }
        }
        State::SortField => fields(&mut push, State::AfterSort),
        State::AfterSort => {
            push("Desc", Token::Desc, State::AfterDesc);
            push("And", Token::And, State::SortField);
        }
        State::AfterDesc => push("And", Token::And, State::SortField),
        State::End => {}
    }
    // 先试长的：`IdCard` 优先于 `Id`，失败再回退。
    out.sort_by_key(|(text, _, _)| std::cmp::Reverse(text.len()));
    out
}

fn walk(state: State, rest: &str, columns: &[Column], path: &mut Vec<Token>) -> bool {
    if rest.is_empty() {
        return state.complete();
    }
    for (text, token, to) in next(state, columns) {
        if let Some(tail) = rest.strip_prefix(text.as_str()) {
            path.push(token);
            if walk(to, tail, columns, path) {
                return true;
            }
            path.pop();
        }
    }
    false
}

/// `typed` 之后可以接着写的完整名字。
pub fn suggestions(typed: &str, columns: &[Column]) -> Vec<String> {
    fn go(
        state: State,
        typed: &str,
        at: usize,
        columns: &[Column],
        out: &mut BTreeSet<(usize, String)>,
    ) {
        let rest = &typed[at..];
        for (text, _, to) in next(state, columns) {
            if !rest.is_empty() && rest.starts_with(text.as_str()) {
                go(to, typed, at + text.len(), columns, out);
            }
            let ahead = text.len() > rest.len()
                && text.is_char_boundary(rest.len())
                && text[..rest.len()].eq_ignore_ascii_case(rest);
            if ahead {
                out.insert((usize::MAX - at, format!("{}{text}", &typed[..at])));
            }
        }
    }
    let mut out = BTreeSet::new();
    go(State::Start, typed, 0, columns, &mut out);
    let mut seen = BTreeSet::new();
    out.into_iter()
        .map(|(_, name)| name)
        .filter(|name| seen.insert(name.clone()))
        .collect()
}

/// 生成结果：方法声明与 XML 语句。
#[derive(Clone, Debug, PartialEq)]
pub struct Generated {
    pub returns: String,
    pub params: String,
    pub xml: String,
}

/// `@Select("…")` 里用的写法：一行，有动态标签时包在 `<script>` 里。
pub fn annotation_sql(name: &str, mapping: &Mapping) -> Option<String> {
    let mapping = Mapping {
        column_list: None,
        ..mapping.clone()
    };
    let xml = generate(name, &mapping)?.xml;
    let lines: Vec<_> = xml.lines().map(str::trim).collect();
    let sql = lines[1..lines.len() - 1].join(" ");
    Some(if sql.contains('<') {
        format!("<script>{sql}</script>")
    } else {
        sql
    })
}

struct Params {
    used: BTreeSet<String>,
    list: Vec<String>,
}

impl Params {
    /// 同名参数（`MoneyBefore…MoneyAfter`）第二个起加 `old` 前缀，与 MybatisX 一致。
    fn add(&mut self, name: &str, ty: &str) -> String {
        let mut name = name.to_owned();
        while !self.used.insert(name.clone()) {
            name = format!("old{}", capitalize(&name));
        }
        self.list.push(format!("@Param(\"{name}\") {ty} {name}"));
        name
    }
}

pub fn generate(name: &str, mapping: &Mapping) -> Option<Generated> {
    let columns = &mapping.columns;
    let mut path = Vec::new();
    if columns.is_empty() || !walk(State::Start, name, columns, &mut path) {
        return None;
    }
    let Some(Token::Verb(kind)) = path.first().cloned() else {
        return None;
    };
    let tokens = &path[1..];
    if kind == Kind::Insert {
        let Some(Token::Insert(variant)) = tokens.first() else {
            return None;
        };
        return Some(insert(name, variant, mapping));
    }

    if tokens.first() == Some(&Token::Insert("Selective")) {
        return update_selective(name, mapping);
    }

    let mut params = Params {
        used: BTreeSet::new(),
        list: Vec::new(),
    };
    let by = tokens.iter().position(|t| *t == Token::By);
    let order = tokens.iter().position(|t| *t == Token::OrderBy);
    let head_end = by.or(order).unwrap_or(tokens.len());
    let picked: Vec<&Column> = tokens[..head_end]
        .iter()
        .filter_map(|t| match t {
            Token::Field(i) => Some(&columns[*i]),
            _ => None,
        })
        .collect();

    let mut lines: Vec<String> = Vec::new();
    match kind {
        Kind::Select => {
            lines.push("select".into());
            if !picked.is_empty() {
                let names: Vec<_> = picked.iter().map(|c| c.column.clone()).collect();
                lines.push(names.join(", "));
            } else if let Some(id) = &mapping.column_list {
                lines.push(format!("<include refid=\"{id}\"/>"));
            } else {
                let names: Vec<_> = columns.iter().map(|c| c.column.clone()).collect();
                lines.push(names.join(", "));
            }
            lines.push(format!("from {}", mapping.table));
        }
        Kind::Count => {
            lines.push("select count(*)".into());
            lines.push(format!("from {}", mapping.table));
        }
        Kind::Update => {
            lines.push(format!("update {}", mapping.table));
            for (i, column) in picked.iter().enumerate() {
                let param = params.add(&column.property, &column.ty);
                let lead = if i == 0 { "set " } else { "    " };
                let comma = if i + 1 < picked.len() { "," } else { "" };
                lines.push(format!(
                    "{lead}{} = {}{comma}",
                    column.column,
                    column.placeholder(&param)
                ));
            }
        }
        Kind::Delete => lines.push(format!("delete from {}", mapping.table)),
        Kind::Insert => unreachable!("handled above"),
    }

    if let Some(by) = by {
        lines.push("where".into());
        conditions(
            &tokens[by + 1..order.unwrap_or(tokens.len())],
            columns,
            &mut params,
            &mut lines,
        );
    }
    if let Some(order) = order {
        let mut sorts: Vec<String> = Vec::new();
        for token in &tokens[order + 1..] {
            match token {
                Token::Field(i) => sorts.push(columns[*i].column.clone()),
                Token::Desc => {
                    if let Some(last) = sorts.last_mut() {
                        last.push_str(" desc");
                    }
                }
                _ => {}
            }
        }
        lines.push(format!("order by {}", sorts.join(", ")));
    }

    let (tag, returns, result) = match kind {
        Kind::Select => {
            let returns = if tokens.first() == Some(&Token::One) {
                mapping.entity.clone()
            } else {
                format!("List<{}>", mapping.entity)
            };
            let result = match &mapping.result_map {
                Some(id) => format!(" resultMap=\"{id}\""),
                None => format!(" resultType=\"{}\"", mapping.entity_fqn),
            };
            ("select", returns, result)
        }
        Kind::Count => ("select", "int".into(), " resultType=\"int\"".into()),
        Kind::Update => ("update", "int".into(), String::new()),
        _ => ("delete", "int".into(), String::new()),
    };
    Some(Generated {
        returns,
        params: params.list.join(", "),
        xml: statement(tag, name, &result, &lines),
    })
}

fn conditions(tokens: &[Token], columns: &[Column], params: &mut Params, lines: &mut Vec<String>) {
    let mut join = "";
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::And => join = "AND ",
            Token::Or => join = "OR ",
            Token::Field(at) => {
                let column = &columns[*at];
                let suffix = match tokens.get(i + 1) {
                    Some(Token::Suffix(s)) => {
                        i += 1;
                        *s
                    }
                    _ => "Equals",
                };
                for (n, line) in condition(column, suffix, params).into_iter().enumerate() {
                    lines.push(if n == 0 {
                        format!("{join}{line}")
                    } else {
                        line
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
}

fn condition(column: &Column, suffix: &str, params: &mut Params) -> Vec<String> {
    let name = &column.column;
    let mut binary = |op: &str| {
        let param = params.add(&column.property, &column.ty);
        vec![format!("{name} {op} {}", column.placeholder(&param))]
    };
    match suffix {
        "Equals" | "Is" => binary("="),
        "LessThan" | "Before" => binary("<![CDATA[ < ]]>"),
        "LessThanEqual" => binary("<![CDATA[ <= ]]>"),
        "GreaterThan" | "After" => binary(">"),
        "GreaterThanEqual" => binary(">="),
        "Like" => binary("like"),
        "NotLike" => binary("not like"),
        "Not" => binary("<![CDATA[ <> ]]>"),
        "IsNull" => vec![format!("{name} is null")],
        "IsNotNull" | "NotNull" => vec![format!("{name} is not null")],
        "True" => vec![format!("{name} = true")],
        "False" => vec![format!("{name} = false")],
        "Between" => {
            let tip = column.tip();
            let begin = params.add(&format!("begin{tip}"), &column.ty);
            let end = params.add(&format!("end{tip}"), &column.ty);
            vec![format!(
                "{name} between {} and {}",
                column.placeholder(&begin),
                column.placeholder(&end)
            )]
        }
        "In" | "NotIn" => {
            let list = params.add(
                &format!("{}List", column.property),
                &format!("Collection<{}>", boxed(&column.ty)),
            );
            let op = if suffix == "In" { "in" } else { "not in" };
            vec![
                format!("{name} {op}"),
                format!(
                    "<foreach collection=\"{list}\" item=\"item\" open=\"(\" close=\")\" separator=\",\">"
                ),
                format!("    {}", column.placeholder("item")),
                "</foreach>".into(),
            ]
        }
        // MybatisX 把 StartWith 写成 CONCAT('%', x)、EndWith 写成 CONCAT(x, '%')，两者正好反了；
        // 这里按名字的意思生成。
        "StartWith" | "EndWith" | "Containing" => {
            let param = params.add(&column.property, &column.ty);
            let value = column.placeholder(&param);
            vec![match suffix {
                "StartWith" => format!("{name} like CONCAT({value}, '%')"),
                "EndWith" => format!("{name} like CONCAT('%', {value})"),
                _ => format!("{name} like CONCAT('%', {value}, '%')"),
            }]
        }
        "IgnoreCase" => {
            let param = params.add(&column.property, &column.ty);
            vec![format!(
                "UPPER({name}) = UPPER({})",
                column.placeholder(&param)
            )]
        }
        _ => Vec::new(),
    }
}

/// 按主键更新非空字段；没有主键就不生成，免得更新整张表。
fn update_selective(name: &str, mapping: &Mapping) -> Option<Generated> {
    let property = mapping.key.as_deref().unwrap_or("id");
    let key = mapping.columns.iter().find(|c| c.property == property)?;
    let single = crate::text::to_camel_case(&mapping.entity, false);
    let mut lines = vec![format!("update {}", mapping.table), "<set>".into()];
    for c in mapping.columns.iter().filter(|c| c.property != property) {
        lines.push(format!(
            "    <if test=\"{} != null\">{} = {},</if>",
            c.property,
            c.column,
            c.placeholder(&c.property)
        ));
    }
    lines.push("</set>".into());
    lines.push(format!(
        "where {} = {}",
        key.column,
        key.placeholder(property)
    ));
    Some(Generated {
        returns: "int".into(),
        params: format!("{} {single}", mapping.entity),
        xml: statement("update", name, "", &lines),
    })
}

fn insert(name: &str, variant: &str, mapping: &Mapping) -> Generated {
    let entity = &mapping.entity;
    let single = crate::text::to_camel_case(entity, false);
    let columns = &mapping.columns;
    let names = columns
        .iter()
        .map(|c| c.column.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let values = |prefix: &str| {
        columns
            .iter()
            .map(|c| c.placeholder(&format!("{prefix}{}", c.property)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let table = &mapping.table;
    let list = format!("{single}Collection");
    let mut lines = Vec::new();
    let mut params = format!("@Param(\"{list}\") Collection<{entity}> {list}");
    match variant {
        "All" => {
            params = format!("{entity} {single}");
            lines.push(format!("insert into {table}"));
            lines.push(format!("({names})"));
            lines.push("values".into());
            lines.push(format!("({})", values("")));
        }
        "Selective" => {
            params = format!("{entity} {single}");
            lines.push(format!("insert into {table}"));
            for value in [false, true] {
                if value {
                    lines.push("values".into());
                }
                lines.push("<trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">".into());
                for c in columns {
                    let text = if value {
                        c.placeholder(&c.property)
                    } else {
                        c.column.clone()
                    };
                    lines.push(format!(
                        "    <if test=\"{} != null\">{text},</if>",
                        c.property
                    ));
                }
                lines.push("</trim>".into());
            }
        }
        "Batch" => {
            lines.push(format!("insert into {table} ({names})"));
            lines.push("values".into());
            lines.push(format!(
                "<foreach collection=\"{list}\" item=\"item\" separator=\",\">"
            ));
            lines.push(format!("    ({})", values("item.")));
            lines.push("</foreach>".into());
        }
        "BatchWithAll" => {
            lines.push("insert all".into());
            lines.push(format!("<foreach collection=\"{list}\" item=\"item\">"));
            lines.push(format!("    into {table} ({names})"));
            lines.push(format!("    values ({})", values("item.")));
            lines.push("</foreach>".into());
            lines.push("select 1 from dual".into());
        }
        _ => {
            lines.push(format!("insert into {table} ({names})"));
            lines.push("(".into());
            lines.push(format!(
                "<foreach collection=\"{list}\" item=\"item\" separator=\"union all\">"
            ));
            lines.push(format!("    select {} from dual", values("item.")));
            lines.push("</foreach>".into());
            lines.push(")".into());
        }
    }
    Generated {
        returns: "int".into(),
        params,
        xml: statement("insert", name, "", &lines),
    }
}

fn statement(tag: &str, id: &str, attrs: &str, lines: &[String]) -> String {
    let mut out = format!("    <{tag} id=\"{id}\"{attrs}>\n");
    for line in lines {
        out.push_str("        ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("    </{tag}>"));
    out
}

fn boxed(ty: &str) -> &str {
    match ty {
        "int" => "Integer",
        "long" => "Long",
        "short" => "Short",
        "byte" => "Byte",
        "double" => "Double",
        "float" => "Float",
        "boolean" => "Boolean",
        "char" => "Character",
        other => other,
    }
}

fn jdbc_type(ty: &str) -> Option<&'static str> {
    Some(match ty.rsplit('.').next().unwrap_or(ty) {
        "String" => "VARCHAR",
        "Integer" | "int" | "Long" | "long" | "Short" | "short" | "BigInteger" => "NUMERIC",
        "BigDecimal" => "DECIMAL",
        "Double" | "double" => "DOUBLE",
        "Float" | "float" => "FLOAT",
        "Byte" | "byte" => "TINYINT",
        "Boolean" | "boolean" => "BOOLEAN",
        "Date" | "LocalDateTime" | "Timestamp" => "TIMESTAMP",
        "LocalDate" => "DATE",
        "LocalTime" => "TIME",
        "byte[]" | "Byte[]" => "BLOB",
        _ => return None,
    })
}

// ---------------------------------------------------------------- 映射信息

pub fn imports_of(text: &str) -> Vec<String> {
    mask_java(text)
        .lines()
        .filter_map(|line| line.trim().strip_prefix("import "))
        .filter_map(|line| line.strip_suffix(';'))
        .filter(|line| !line.starts_with("static "))
        .map(|line| line.trim().to_owned())
        .collect()
}

fn columns_of(text: &str, java: &JavaType) -> Vec<Column> {
    java.fields
        .iter()
        .filter(|f| {
            let head = &text[f.start..f.name_start];
            let modifier = |word: &str| head.split_whitespace().any(|w| w == word);
            let absent = f
                .annotation("TableField")
                .is_some_and(|a| a.args.replace(' ', "").contains("exist=false"));
            !modifier("static") && !modifier("transient") && !absent
        })
        .map(|f| Column {
            property: f.name.clone(),
            column: ["TableId", "TableField", "Column"]
                .iter()
                .find_map(|a| f.annotation(a))
                .and_then(annotated_column)
                .unwrap_or_else(|| camel_to_snake(&f.name)),
            ty: f.ty.clone(),
        })
        .collect()
}

/// 注解里的列名：`@TableField("x")`、`value = "x"` 或 `name = "x"`；`fill = …` 之类不算。
fn annotated_column(annotation: &crate::java::Annotation) -> Option<String> {
    let args = annotation
        .args
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')');
    crate::java::split_top_level(args, ',')
        .into_iter()
        .find_map(|part| {
            let value = match part.split_once('=') {
                Some((key, value)) if matches!(key.trim(), "value" | "name") => value,
                Some(_) => return None,
                None => part,
            };
            let name = value.trim().strip_prefix('"')?.strip_suffix('"')?;
            let name = name.trim_matches('`').trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
}

/// resultMap 自己的 `<id>` / `<result>`；`<association>`、`<collection>` 里的属于关联对象，不算。
fn own_columns(body: &str) -> Vec<&str> {
    const NESTED: &[&str] = &["association", "collection", "discriminator", "constructor"];
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut rest = body;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let mut quote = None;
        let end = rest
            .find(|c: char| match quote {
                Some(open) => {
                    if c == open {
                        quote = None;
                    }
                    false
                }
                None => {
                    if matches!(c, '"' | '\'') {
                        quote = Some(c);
                    }
                    c == '>'
                }
            })
            .unwrap_or(rest.len());
        let tag = &rest[..end];
        rest = &rest[end..];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if NESTED.contains(&name) {
            if closing {
                depth = depth.saturating_sub(1);
            } else if !tag.ends_with('/') {
                depth += 1;
            }
        } else if depth == 0 && !closing && matches!(name, "id" | "result") {
            out.push(tag);
        }
    }
    out
}

fn apply_xml(mapping: &mut Mapping, xml: &str) {
    for (tag, after) in tags(xml, "resultMap") {
        let matches = attribute(tag, "type").is_some_and(|t| {
            t == mapping.entity_fqn || t.rsplit('.').next() == Some(mapping.entity.as_str())
        });
        let Some(id) = attribute(tag, "id").filter(|_| matches) else {
            continue;
        };
        if mapping.result_map.is_some() && id != "BaseResultMap" {
            continue;
        }
        mapping.result_map = Some(id.to_owned());
        let body = after.split("</resultMap>").next().unwrap_or("");
        for tag in own_columns(body) {
            if let (Some(column), Some(property)) =
                (attribute(tag, "column"), attribute(tag, "property"))
                && let Some(field) = mapping.columns.iter_mut().find(|c| c.property == property)
            {
                field.column = column.to_owned();
            }
        }
    }
    mapping.column_list = tags(xml, "sql")
        .filter_map(|(tag, _)| attribute(tag, "id"))
        .find(|id| {
            matches!(
                id.to_ascii_lowercase().as_str(),
                "base_column_list" | "basecolumnlist"
            )
        })
        .map(str::to_owned);
}

/// 由 Mapper 找实体：先看 `BaseMapper<T>`，再看 XML 的 resultMap。
pub fn mapping_for(project: &Project, java: &JavaType, xml: Option<&str>) -> Option<Mapping> {
    let name = java.base_mapper_entity.clone().or_else(|| {
        let mut maps: Vec<_> = tags(xml?, "resultMap")
            .filter_map(|(tag, _)| Some((attribute(tag, "id")?, attribute(tag, "type")?)))
            .collect();
        maps.sort_by_key(|(id, _)| *id != "BaseResultMap");
        maps.first().map(|(_, ty)| (*ty).to_owned())
    })?;
    let mut mapping = entity_mapping(project, &name)?;
    if let Some(xml) = xml {
        apply_xml(&mut mapping, xml);
    }
    Some(mapping)
}

/// 实体自身的映射：表名、字段（含父类里的 id、createTime 等公共字段）。
pub fn entity_mapping(project: &Project, name: &str) -> Option<Mapping> {
    let (path, entity) = find_java_by_name(project, name)?;
    let text = project.read_file(&path).ok()?;
    let mut mapping = Mapping {
        entity: entity.name.clone(),
        entity_fqn: entity.fqn.clone(),
        table: table_of(&entity, ""),
        columns: columns_of(&text, &entity),
        key: key_of(&entity),
        entity_imports: imports_of(&text),
        ..Mapping::default()
    };
    let mut parent = superclass(&text);
    for _ in 0..3 {
        let Some((path, java)) = parent.and_then(|p| find_java_by_name(project, &p)) else {
            break;
        };
        let Ok(text) = project.read_file(&path) else {
            break;
        };
        for column in columns_of(&text, &java) {
            if !mapping
                .columns
                .iter()
                .any(|c| c.property == column.property)
            {
                mapping.columns.push(column);
            }
        }
        mapping.key = mapping.key.take().or_else(|| key_of(&java));
        mapping.entity_imports.extend(imports_of(&text));
        parent = superclass(&text);
    }
    Some(mapping)
}

fn key_of(java: &JavaType) -> Option<String> {
    java.fields
        .iter()
        .find(|f| f.annotation("TableId").is_some())
        .map(|f| f.name.clone())
}

fn superclass(text: &str) -> Option<String> {
    let masked = mask_java(text);
    let at = masked.find(" extends ")?;
    if masked.find('{').is_some_and(|open| open < at) {
        return None;
    }
    let name: String = masked[at + 9..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
        .collect();
    (!name.is_empty()).then_some(name)
}

// ---------------------------------------------------------------- 编辑器

/// 光标所在的、还没写成声明的方法名：独占成员位置，后面不是括号。
fn bare_name(text: &str, byte: usize) -> Option<(usize, usize)> {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let byte = byte.min(text.len());
    let start = text[..byte].rfind(|c| !ident(c)).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[byte..]
        .find(|c| !ident(c))
        .map_or(text.len(), |i| byte + i);
    let (line_start, _) = line_bounds(text, start);
    let masked = mask_java(text);
    // 注释与字符串在 mask 后是空白。
    if start == end || masked.get(start..end) != text.get(start..end) {
        return None;
    }
    let open = masked[..start].matches('{').count();
    let close = masked[..start].matches('}').count();
    if open != close + 1 || !text[line_start..start].trim().is_empty() {
        return None;
    }
    Some((start, end))
}

thread_local! {
    /// 输入时每个字符都会问一次补全，映射信息短暂缓存以守住 50 ms。
    static RECENT: RefCell<Option<(String, Instant, Mapping)>> = const { RefCell::new(None) };
}

fn completion_mapping(doc: &Document, java: &JavaType) -> Option<Mapping> {
    let cached = RECENT.with(|r| {
        r.borrow()
            .as_ref()
            .filter(|(path, at, _)| *path == doc.path && at.elapsed() < Duration::from_secs(5))
            .map(|(_, _, mapping)| mapping.clone())
    });
    if cached.is_some() {
        return cached;
    }
    let project = host::project_of(&doc.path)?;
    let xml = if java.base_mapper_entity.is_none() {
        crate::features::find_xml_text(&project, java).map(|(_, text)| text)
    } else {
        None
    };
    let mapping = mapping_for(&project, java, xml.as_deref())?;
    RECENT.with(|r| *r.borrow_mut() = Some((doc.path.clone(), Instant::now(), mapping.clone())));
    Some(mapping)
}

pub fn completion(doc: &Document, java: &JavaType, byte: usize) -> Vec<CompletionItem> {
    let Some((start, end)) = bare_name(&doc.text, byte) else {
        return Vec::new();
    };
    let typed = &doc.text[start..byte.max(start)];
    let Some(mapping) = completion_mapping(doc, java) else {
        return Vec::new();
    };
    suggestions(typed, &mapping.columns)
        .into_iter()
        .take(200)
        .enumerate()
        .map(|(i, name)| {
            let mut item = CompletionItem::new(&name, CompletionKind::Method);
            item.detail = Some(format!("{} · {}", mapping.table, mapping.entity));
            item.replace = Some(range(&doc.text, start, end));
            item.sort_text = Some(format!("0{i:04}"));
            item
        })
        .collect()
}

/// 光标处能生成 SQL 的方法名：裸方法名，或已经写好声明但 XML 里还没有的方法。
pub fn target(text: &str, java: &JavaType, byte: usize) -> Option<Target> {
    if let Some(method) = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end && m.is_abstract())
    {
        // 没写分号的裸名字会被并进下一个方法，所以先排除光标其实停在裸名字上的情况。
        let on_bare = bare_name(text, byte).is_some_and(|(_, end)| end <= method.name_start);
        if !on_bare {
            return (!method.has_annotation_sql()).then_some(Target::Declared);
        }
    }
    bare_name(text, byte).map(|(start, end)| Target::Bare(start, end))
}

pub enum Target {
    Declared,
    Bare(usize, usize),
}

/// 粗略判断方法名是否以支持的动词开头，决定要不要显示操作；真正的解析在用户选中后进行。
pub fn looks_generable(name: &str) -> bool {
    next(State::Start, &[]).iter().any(|(verb, _, _)| {
        name.strip_prefix(verb.as_str()).is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_uppercase()) || (verb == "count" && rest.is_empty())
        })
    })
}

/// 生成方法声明（裸名字时）、import 与 XML 语句，两个文件一次改完、可一起撤销。
pub fn edits(
    project: &Project,
    path: &str,
    text: &str,
    name: &str,
) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
    // 裸名字没有分号，会和后面的方法连在一起；换成等长空白再解析，偏移不变。
    let java = parse_java(text).ok_or_else(|| {
        Error::Invalid(tr!(
            "无法解析 Mapper 接口",
            "The mapper interface could not be parsed"
        ))
    })?;
    let bare = find_bare(text, name);
    let java = match bare {
        Some((start, end)) => {
            let mut blank = text.to_owned();
            blank.replace_range(start..end, &" ".repeat(end - start));
            parse_java(&blank).unwrap_or(java)
        }
        None => java,
    };
    let xml_path = match crate::features::find_xml_text(project, &java) {
        Some((xml_path, _)) => xml_path,
        None => crate::codegen::ensure_mapper_xml(project, path, &java)?,
    };
    let xml = project.read_file(&xml_path)?;
    if parse_mapper(&xml).is_some_and(|m| m.statement(name).is_some()) {
        return Err(Error::Invalid(tr!(
            "{xml_path} 里已经有 {name} 语句",
            "{xml_path} already has the statement {name}"
        )));
    }
    let mapping = mapping_for(project, &java, Some(&xml)).ok_or_else(|| {
        Error::Invalid(tr!(
            "找不到实体类：请让 Mapper 继承 BaseMapper<实体>，或在 XML 里声明 resultMap",
            "No entity class was found. Extend BaseMapper<Entity> or declare a resultMap in the XML"
        ))
    })?;
    let generated = generate(name, &mapping).ok_or_else(|| {
        Error::Invalid(tr!("无法从方法名 {name} 推导 SQL：字段名要与 {} 的属性一致", "No SQL can be derived from the method name {name}: field names must match the properties of {}",
            mapping.entity
        ))
    })?;

    let mut out = Vec::new();
    if let Some((start, end)) = bare {
        let mut java_edits = vec![TextEdit {
            range: range(text, start, end),
            text: format!("{} {name}({});", generated.returns, generated.params),
        }];
        java_edits.extend(import_edit(text, &java, &mapping, &generated));
        out.push((path.to_owned(), java_edits));
    }
    let at = xml.rfind("</mapper>").ok_or_else(|| {
        Error::Invalid(tr!(
            "{xml_path} 里没有 </mapper>",
            "{xml_path} has no </mapper>"
        ))
    })?;
    let at = xml[..at].trim_end().len();
    out.push((
        xml_path,
        vec![TextEdit {
            range: range(&xml, at, at),
            text: format!("\n\n{}", generated.xml),
        }],
    ));
    Ok(out)
}

fn find_bare(text: &str, name: &str) -> Option<(usize, usize)> {
    text.match_indices(name)
        .find_map(|(at, _)| bare_name(text, at).filter(|&(s, e)| s == at && e == at + name.len()))
        .filter(|&(_, end)| !text[end..].trim_start().starts_with('('))
}

fn import_edit(
    text: &str,
    java: &JavaType,
    mapping: &Mapping,
    generated: &Generated,
) -> Option<TextEdit> {
    let code = format!("{} {}", generated.returns, generated.params);
    let uses = |fqn: &str| {
        let simple = fqn.rsplit('.').next().unwrap_or(fqn);
        code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|w| w == simple)
    };
    let wanted: Vec<&str> = [
        PARAM,
        "java.util.Collection",
        "java.util.List",
        mapping.entity_fqn.as_str(),
    ]
    .into_iter()
    .chain(mapping.entity_imports.iter().map(String::as_str))
    .filter(|fqn| uses(fqn))
    .collect();
    add_imports(text, java, &wanted)
}

pub const PARAM: &str = "org.apache.ibatis.annotations.Param";

/// 补上 `fqns` 里还没有的 import；都有时返回 `None`。
pub fn add_imports(text: &str, java: &JavaType, fqns: &[&str]) -> Option<TextEdit> {
    let existing = imports_of(text);
    let mut wanted: Vec<&str> = Vec::new();
    for fqn in fqns {
        let (package, _) = fqn.rsplit_once('.').unwrap_or(("", fqn));
        let known = package.is_empty()
            || package == java.package
            || existing
                .iter()
                .any(|i| i == fqn || i.strip_suffix(".*") == Some(package));
        if !known && !wanted.contains(fqn) {
            wanted.push(fqn);
        }
    }
    if wanted.is_empty() {
        return None;
    }
    let block: String = wanted.iter().map(|w| format!("import {w};\n")).collect();
    let masked = mask_java(text);
    let line_after = |at: usize| masked[at..].find('\n').map_or(masked.len(), |i| at + i + 1);
    let last_import = masked
        .match_indices("import ")
        .filter(|(i, _)| *i == 0 || masked[..*i].ends_with('\n'))
        .last();
    let (at, new_text) = match last_import {
        Some((i, _)) => (line_after(i), block),
        None => match masked.find("package ") {
            Some(i) => (line_after(i), format!("\n{block}")),
            None => (0, format!("{block}\n")),
        },
    };
    Some(TextEdit {
        range: range(text, at, at),
        text: new_text,
    })
}

#[cfg(test)]
#[path = "smartjpa_tests.rs"]
mod tests;
