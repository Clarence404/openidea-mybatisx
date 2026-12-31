//! 按方法名生成 SQL：语法与输出对照 MybatisX 的 smartjpa（selectByIdAndAgeAfter…）。
//!
//! 同一套状态机既解析完整方法名，也给出「下一段可以写什么」，所以提示出来的名字一定能生成 SQL。
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use openidea_plugin::providers::{CompletionItem, CompletionKind, Document};
use openidea_plugin::{Error, NotificationLevel, Project, TextEdit, host};

use crate::project::java_files::find_java_from;
use crate::project::mappers::{extends_plus, table_of};
use crate::syntax::java::{Annotation, JavaType, Method, Param, parse_java};
use crate::syntax::java::{base_type, is_scalar};
use crate::syntax::text::{camel_to_snake, capitalize, line_bounds, mask_java, range};
use crate::syntax::xml::{attribute, parse_mapper, tags};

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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub property: String,
    /// 列名，不带引号。
    pub column: String,
    /// 实体里写成 `` `desc` `` 时的原文：列名是保留字，SQL 里少了引号就是语法错误。
    pub quoted: Option<String>,
    pub ty: String,
    /// `@TableField(typeHandler = …)` 的全限定名。
    pub type_handler: Option<String>,
}

impl Column {
    fn tip(&self) -> String {
        capitalize(&self.property)
    }

    fn sql(&self) -> String {
        self.quoted.clone().unwrap_or_else(|| self.column.clone())
    }

    fn placeholder(&self, param: &str) -> String {
        let mut out = format!("#{{{param}");
        if let Some(jdbc) = jdbc_type(&self.ty) {
            out.push_str(&format!(",jdbcType={jdbc}"));
        }
        if let Some(handler) = &self.type_handler {
            out.push_str(&format!(",typeHandler={handler}"));
        }
        out.push('}');
        out
    }
}

/// `@TableLogic` 字段。MyBatis-Plus 只处理自己的方法，手写和生成的 SQL 要自己带上条件。
#[derive(Clone, Debug, PartialEq)]
pub struct Logic {
    pub property: String,
    /// 没删除的行满足的条件，接在列名后面：`= 0`、`is null`。
    kept: String,
    /// 删除时写入的值。
    deleted: String,
    /// 注解没写值，按 MyBatis-Plus 的默认值算的；项目可能在全局配置里改过。
    assumed: bool,
}

/// 生成一条语句需要的映射信息。
#[derive(Clone, Debug, Default)]
pub struct Mapping {
    pub entity: String,
    pub entity_fqn: String,
    /// SQL 里的写法，可能带 schema 和引号；`@TableName` 里是常量、看不出表名时为空。
    pub table: String,
    pub columns: Vec<Column>,
    /// 不对应列的属性：`exist = false`、transient、静态字段，以及 [`keep_columns`] 去掉的。
    pub skipped: Vec<String>,
    /// 用 MyBatis-Plus：不是列的字段都有标记，其余的都是列。
    pub plus: bool,
    /// `@TableId` 标的主键属性；没有时按 `id`。
    pub key: Option<String>,
    pub result_map: Option<String>,
    /// XML 里已有的全列 `<sql>` 片段 id。
    pub column_list: Option<String>,
    pub logic: Option<Logic>,
    /// 实体和父类的 import，用来补 BigDecimal 之类的字段类型。
    pub entity_imports: Vec<String>,
    /// 实体和父类所在的包：同包的类型在实体里不用 import，在 Mapper 里要。
    pub entity_packages: Vec<String>,
    /// 实体里声明的内部类型（多是枚举）的全限定名。
    pub nested_types: Vec<String>,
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

/// 方法还没有参数时的写法，只用来测试。
#[cfg(test)]
pub fn annotation_sql(name: &str, mapping: &Mapping) -> Option<String> {
    one_line(draft(name, &inline(mapping), &mut Params::default())?)
}

/// `@Select("…")` 里用的写法：一行，有动态标签时包在 `<script>` 里。占位符用方法实际声明的参数名；参数和方法名对不上时返回 `None`。
pub fn annotation_sql_for(text: &str, method: &Method, mapping: &Mapping) -> Option<String> {
    let mapping = inline(mapping);
    let mut asked = Params::default();
    draft(&method.name, &mapping, &mut asked)?;
    let bound = bind(&asked.slots, text, method, &mapping)?;
    one_line(draft(&method.name, &mapping, &mut Params::bound(bound))?)
}

/// 注解里引用不了 XML 的 `<sql>` 片段。
fn inline(mapping: &Mapping) -> Mapping {
    Mapping {
        column_list: None,
        ..mapping.clone()
    }
}

fn one_line(draft: Draft) -> Option<String> {
    let lines: Vec<_> = draft
        .lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.starts_with("<!--"))
        .collect();
    let sql = lines.join(" ");
    Some(if sql.contains('<') {
        format!("<script>{sql}</script>")
    } else {
        sql
    })
}

/// 语句要用到的一个参数。
#[derive(Clone, Debug)]
struct Slot {
    name: String,
    ty: String,
    shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    /// 实体属性的值，也可以从实体参数里取。
    Property,
    /// 别的单个值，如 `Between` 的两端。
    Value,
    /// `In` 的集合。
    List,
    /// 实体本身。
    Row,
    /// 一批实体。
    Rows,
}

#[derive(Default)]
struct Params {
    slots: Vec<Slot>,
    /// 方法已经声明时，每个参数在 `#{}` 里的写法，和 `slots` 按顺序对应。
    bound: Option<Vec<String>>,
}

impl Params {
    fn bound(names: Vec<String>) -> Self {
        Self {
            bound: Some(names),
            ..Self::default()
        }
    }

    /// 同名参数（`MoneyBefore…MoneyAfter`）第二个起加 `old` 前缀，与 MybatisX 一致。
    fn add(&mut self, name: &str, ty: &str, shape: Shape) -> String {
        let mut name = name.to_owned();
        while self.slots.iter().any(|slot| slot.name == name) {
            name = format!("old{}", capitalize(&name));
        }
        let written = self
            .bound
            .as_ref()
            .and_then(|names| names.get(self.slots.len()).cloned());
        self.slots.push(Slot {
            name: name.clone(),
            ty: ty.to_owned(),
            shape,
        });
        written.unwrap_or(name)
    }

    fn property(&mut self, column: &Column) -> String {
        self.add(&column.property, &column.ty, Shape::Property)
    }

    /// 实体参数，返回取它的属性时的前缀；生成的声明不加 `@Param`，没有前缀。
    fn row(&mut self, mapping: &Mapping) -> String {
        let name = crate::syntax::text::to_camel_case(&mapping.entity, false);
        let written = self.add(&name, &mapping.entity, Shape::Row);
        if self.bound.is_some() {
            written
        } else {
            String::new()
        }
    }

    fn declaration(&self) -> String {
        let one = |slot: &Slot| match slot.shape {
            Shape::Row => format!("{} {}", slot.ty, slot.name),
            _ => format!("@Param(\"{0}\") {1} {0}", slot.name, slot.ty),
        };
        self.slots.iter().map(one).collect::<Vec<_>>().join(", ")
    }
}

/// 查询结果的形状，决定 `<select>` 用什么结果属性。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rows {
    None,
    Count,
    Entity,
    /// 只查了其中几列。
    Columns(usize),
}

struct Draft {
    returns: String,
    tag: &'static str,
    rows: Rows,
    lines: Vec<String>,
}

impl Draft {
    fn finish(self, name: &str, attrs: &str, params: &Params) -> Generated {
        Generated {
            xml: statement(self.tag, name, attrs, &self.lines),
            returns: self.returns,
            params: params.declaration(),
        }
    }
}

pub fn generate(name: &str, mapping: &Mapping) -> Option<Generated> {
    let mut params = Params::default();
    let draft = draft(name, mapping, &mut params)?;
    let attrs = default_result(draft.rows, mapping);
    Some(draft.finish(name, &attrs, &params))
}

fn default_result(rows: Rows, mapping: &Mapping) -> String {
    match (rows, &mapping.result_map) {
        (Rows::None, _) => String::new(),
        (Rows::Count, _) => " resultType=\"int\"".into(),
        (_, Some(id)) => format!(" resultMap=\"{id}\""),
        (_, None) => format!(" resultType=\"{}\"", mapping.entity_fqn),
    }
}

/// 已经声明的方法为什么不能按名字生成。
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// 方法名推不出 SQL。
    Name,
    /// 参数和方法名对不上；附上方法名需要的参数。
    Params(String),
    /// 返回类型装不下查出来的内容。
    Returns,
}

/// 为已经声明的方法生成语句：占位符用它自己的参数名，结果用它自己的返回类型。
/// 对不上时不生成，猜错的语句要到运行时才报错，或者悄悄查错数据。
pub fn generate_for(
    project: &Project,
    text: &str,
    java: &JavaType,
    method: &Method,
    mapping: &Mapping,
) -> Result<Generated, Refusal> {
    let mut asked = Params::default();
    let rows = draft(&method.name, mapping, &mut asked)
        .ok_or(Refusal::Name)?
        .rows;
    let bound = bind(&asked.slots, text, method, mapping)
        .ok_or_else(|| Refusal::Params(asked.declaration()))?;
    let attrs = result_of(project, java, method, rows, mapping).ok_or(Refusal::Returns)?;
    let mut params = Params::bound(bound);
    let draft = draft(&method.name, mapping, &mut params).ok_or(Refusal::Name)?;
    Ok(draft.finish(&method.name, &attrs, &params))
}

fn result_of(
    project: &Project,
    java: &JavaType,
    method: &Method,
    rows: Rows,
    mapping: &Mapping,
) -> Option<String> {
    let ty = crate::codegen::row_type(method);
    let simple = base_type(ty);
    let single = is_scalar(simple) || matches!(simple, "BigInteger" | "Object");
    let own = match rows {
        Rows::None => return Some(String::new()),
        // 结果交给 ResultHandler。
        _ if ty.is_empty() || ty == "void" => false,
        Rows::Count => match simple {
            "int" | "Integer" => false,
            "long" | "Long" | "short" | "Short" | "BigDecimal" | "BigInteger" => true,
            _ => return None,
        },
        _ if simple == mapping.entity => false,
        Rows::Columns(1) => true,
        _ if single => return None,
        _ => true,
    };
    Some(if own {
        crate::codegen::result_attr(project, java, ty, Some(mapping))
    } else {
        default_result(rows, mapping)
    })
}

/// `@Param("x")`，写成全限定名的也算。
fn param_name(param: &Param) -> Option<&str> {
    param
        .annotations
        .iter()
        .find(|a| a.name.rsplit('.').next() == Some("Param"))
        .and_then(Annotation::value)
}

/// 集合或数组参数：没有 `@Param` 时 MyBatis 给它的名字，和元素类型。
fn elements<'a>(text: &str, param: &'a Param) -> Option<(&'static str, &'a str)> {
    let ty = param.ty.trim();
    // 解析时已经去掉了 `Long... ids` 的点，要看原文。
    if text
        .get(param.start..param.name_start)
        .is_some_and(|head| head.contains("..."))
    {
        return Some(("array", ty));
    }
    if let Some(element) = ty.strip_suffix("[]") {
        return Some(("array", element.trim()));
    }
    let name = match base_type(ty) {
        "List" | "ArrayList" | "LinkedList" => "list",
        "Collection" | "Set" | "HashSet" | "LinkedHashSet" | "Iterable" => "collection",
        _ => return None,
    };
    let inner = ty
        .split_once('<')
        .and_then(|(_, inner)| inner.trim_end().strip_suffix('>'))
        .unwrap_or("");
    let inner = inner.trim();
    Some((name, inner.strip_prefix("? extends ").unwrap_or(inner)))
}

/// 类型属于哪一类。
fn family(ty: &str) -> &str {
    match base_type(ty) {
        "int" | "Integer" | "long" | "Long" | "short" | "Short" | "byte" | "Byte" | "double"
        | "Double" | "float" | "Float" | "BigDecimal" | "BigInteger" => "number",
        "String" | "char" | "Character" => "text",
        "boolean" | "Boolean" => "boolean",
        "Date" | "LocalDate" | "LocalDateTime" | "LocalTime" | "Timestamp" | "OffsetDateTime"
        | "Instant" | "ZonedDateTime" => "time",
        other => other,
    }
}

/// 方法名需要的每个参数，在已声明的方法里怎么引用。对不上时返回 `None`。
fn bind(slots: &[Slot], text: &str, method: &Method, mapping: &Mapping) -> Option<Vec<String>> {
    let declared: Vec<&Param> = method.params.iter().filter(|p| !p.is_special()).collect();
    // 只有一个参数时 MyBatis 不按名字找。分页对象也占一个参数，只有这两种类型不算。
    let alone = method
        .params
        .iter()
        .filter(|p| !matches!(base_type(&p.ty), "RowBounds" | "ResultHandler"))
        .count()
        == 1;
    let name = |param: &Param| param_name(param).unwrap_or(&param.name).to_owned();
    let reference = |param: &Param| match elements(text, param) {
        Some((default, _)) if alone && param_name(param).is_none() => default.to_owned(),
        _ => name(param),
    };
    let prefix = |param: &Param| {
        if alone && param_name(param).is_none() {
            String::new()
        } else {
            format!("{}.", name(param))
        }
    };
    let is_entity = |ty: &str| base_type(ty) == mapping.entity;
    // 方法名用不上的参数，生成的 SQL 会悄悄忽略它。
    if slots.is_empty() {
        return declared.is_empty().then(Vec::new);
    }
    if let [param] = declared.as_slice() {
        let many = elements(text, param);
        match slots {
            [slot] if slot.shape == Shape::Row => {
                return (many.is_none() && is_entity(&param.ty)).then(|| vec![prefix(param)]);
            }
            [slot] if slot.shape == Shape::Rows => {
                return many
                    .is_some_and(|(_, element)| is_entity(element))
                    .then(|| vec![reference(param)]);
            }
            _ if many.is_none() && is_entity(&param.ty) => {
                // 同一个属性用两次（`MoneyBefore…MoneyAfter`）时，实体里只有一个值。
                return slots
                    .iter()
                    .map(|slot| {
                        let own = slot.shape == Shape::Property
                            && mapping.columns.iter().any(|c| c.property == slot.name);
                        own.then(|| format!("{}{}", prefix(param), slot.name))
                    })
                    .collect();
            }
            _ => {}
        }
    }
    let paired = pair(slots, text, &declared)?;
    Some(paired.into_iter().map(reference).collect())
}

/// 方法名要的每个参数是哪个声明的参数。先看名字，剩下的看类型，再看类别（都是数、都是时间）。
/// 同一种有几个时按顺序；两边个数不同就分不清谁是谁，留给下一步。
fn pair<'a>(slots: &[Slot], text: &str, declared: &[&'a Param]) -> Option<Vec<&'a Param>> {
    fn exact(ty: &str) -> &str {
        boxed(base_type(ty))
    }
    if declared.len() != slots.len() {
        return None;
    }
    // 是不是集合，和（元素的）类型。
    let wanted: Vec<_> = slots
        .iter()
        .map(|slot| match (slot.shape, slot.ty.split_once('<')) {
            (Shape::List, Some((_, element))) => (true, element.trim_end_matches('>')),
            _ => (false, slot.ty.as_str()),
        })
        .collect();
    let given: Vec<_> = declared
        .iter()
        .map(|param| match elements(text, param) {
            Some((_, element)) => (true, element),
            None => (false, param.ty.as_str()),
        })
        .collect();
    let named = |slot: &Slot| {
        let mut params = declared.iter();
        params.position(|param| param_name(param).unwrap_or(&param.name) == slot.name)
    };
    let mut found: Vec<Option<usize>> = slots.iter().map(named).collect();
    for kind in [exact as fn(&str) -> &str, family] {
        let before = found.clone();
        for (i, (many, ty)) in wanted.iter().enumerate() {
            let alike = |other: &(bool, &str)| other.0 == *many && kind(other.1) == kind(ty);
            let same: Vec<_> = (0..slots.len())
                .filter(|&k| before[k].is_none() && alike(&wanted[k]))
                .collect();
            let params: Vec<_> = (0..declared.len())
                .filter(|&j| !before.contains(&Some(j)) && alike(&given[j]))
                .collect();
            if same.len() == params.len()
                && let Some(nth) = same.iter().position(|&k| k == i)
            {
                found[i] = Some(params[nth]);
            }
        }
    }
    let left: Vec<_> = (0..declared.len())
        .filter(|&j| !found.contains(&Some(j)))
        .collect();
    let mut left = left.into_iter();
    let pairs = found.into_iter().zip(&wanted).map(|(found, wanted)| {
        let j = found.or_else(|| left.next())?;
        let (many, ty) = given[j];
        // 类型对不上时，没写元素类型的集合可以用；只有一个参数时，写成什么类型都行。
        let usable = if many {
            ty.is_empty()
        } else {
            slots.len() == 1 && is_scalar(base_type(ty))
        };
        (many == wanted.0 && (found.is_some() || usable)).then(|| declared[j])
    });
    pairs.collect()
}

fn draft(name: &str, mapping: &Mapping, params: &mut Params) -> Option<Draft> {
    let columns = &mapping.columns;
    let mut path = Vec::new();
    if columns.is_empty()
        || mapping.table.is_empty()
        || !walk(State::Start, name, columns, &mut path)
    {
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
        return Some(insert(variant, mapping, params));
    }

    if tokens.first() == Some(&Token::Insert("Selective")) {
        return update_selective(mapping, params);
    }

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
    let filter = by.map_or(&[][..], |by| &tokens[by + 1..order.unwrap_or(tokens.len())]);
    // 方法名自己写了逻辑删除字段（清理已删除的行、恢复一行）时照它的意思，不再加条件。
    let logic = mapping.logic.as_ref().and_then(|logic| {
        let column = columns.iter().find(|c| c.property == logic.property)?;
        let filtered = filter
            .iter()
            .any(|t| matches!(t, Token::Field(i) if columns[*i].property == logic.property));
        let written = kind == Kind::Update && picked.contains(&column);
        (!filtered && !written).then_some((logic, column))
    });

    let mut lines: Vec<String> = Vec::new();
    match kind {
        Kind::Select => {
            lines.push("select".into());
            if !picked.is_empty() {
                let names: Vec<_> = picked.iter().map(|c| c.sql()).collect();
                lines.push(names.join(", "));
            } else if let Some(id) = &mapping.column_list {
                lines.push(format!("<include refid=\"{id}\"/>"));
            } else {
                let names: Vec<_> = columns.iter().map(Column::sql).collect();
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
                let param = params.property(column);
                let lead = if i == 0 { "set " } else { "    " };
                let comma = if i + 1 < picked.len() { "," } else { "" };
                lines.push(format!(
                    "{lead}{} = {}{comma}",
                    column.sql(),
                    column.placeholder(&param)
                ));
            }
        }
        Kind::Delete => match logic {
            Some((logic, column)) => {
                lines.push(format!("update {}", mapping.table));
                lines.push(format!("set {} = {}", column.sql(), logic.deleted));
            }
            None => lines.push(format!("delete from {}", mapping.table)),
        },
        Kind::Insert => unreachable!("handled above"),
    }

    let mut wheres = conditions(filter, columns, params);
    if let Some((logic, column)) = logic {
        // `a OR b` 要先括起来，否则条件只管住最后一段。
        if filter.contains(&Token::Or) {
            wheres[0].insert(0, '(');
            wheres.last_mut()?.push(')');
        }
        let and = if wheres.is_empty() { "" } else { "AND " };
        wheres.push(format!("{and}{} {}", column.sql(), logic.kept));
    }
    if !wheres.is_empty() {
        lines.push("where".into());
        lines.append(&mut wheres);
    }
    if let Some(order) = order {
        let mut sorts: Vec<String> = Vec::new();
        for token in &tokens[order + 1..] {
            match token {
                Token::Field(i) => sorts.push(columns[*i].sql()),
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
    if logic.is_some_and(|(logic, _)| logic.assumed) {
        let note = tr!(
            "逻辑删除用的是默认值，项目的全局配置不同时请对应修改",
            "Logical delete uses the default values. Change them if the global configuration differs"
        );
        lines.insert(0, format!("<!-- {note} -->"));
    }

    let (tag, returns, rows) = match kind {
        Kind::Select => {
            let returns = if tokens.first() == Some(&Token::One) {
                mapping.entity.clone()
            } else {
                format!("List<{}>", mapping.entity)
            };
            let rows = match picked.len() {
                0 => Rows::Entity,
                n => Rows::Columns(n),
            };
            ("select", returns, rows)
        }
        Kind::Count => ("select", "int".into(), Rows::Count),
        Kind::Delete if logic.is_none() => ("delete", "int".into(), Rows::None),
        _ => ("update", "int".into(), Rows::None),
    };
    Some(Draft {
        returns,
        tag,
        rows,
        lines,
    })
}

fn conditions(tokens: &[Token], columns: &[Column], params: &mut Params) -> Vec<String> {
    let mut lines = Vec::new();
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
    lines
}

fn condition(column: &Column, suffix: &str, params: &mut Params) -> Vec<String> {
    let name = &column.sql();
    let mut binary = |op: &str| {
        let param = params.property(column);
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
            let begin = params.add(&format!("begin{tip}"), &column.ty, Shape::Value);
            let end = params.add(&format!("end{tip}"), &column.ty, Shape::Value);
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
                Shape::List,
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
            let param = params.property(column);
            let value = column.placeholder(&param);
            vec![match suffix {
                "StartWith" => format!("{name} like CONCAT({value}, '%')"),
                "EndWith" => format!("{name} like CONCAT('%', {value})"),
                _ => format!("{name} like CONCAT('%', {value}, '%')"),
            }]
        }
        "IgnoreCase" => {
            let param = params.property(column);
            vec![format!(
                "UPPER({name}) = UPPER({})",
                column.placeholder(&param)
            )]
        }
        _ => Vec::new(),
    }
}

/// 按主键更新非空字段；没有主键就不生成，免得更新整张表。
fn update_selective(mapping: &Mapping, params: &mut Params) -> Option<Draft> {
    let property = mapping.key.as_deref().unwrap_or("id");
    let key = mapping.columns.iter().find(|c| c.property == property)?;
    let prefix = params.row(mapping);
    let mut lines = vec![format!("update {}", mapping.table), "<set>".into()];
    for c in mapping.columns.iter().filter(|c| c.property != property) {
        let value = format!("{prefix}{}", c.property);
        lines.push(format!(
            "    <if test=\"{value} != null\">{} = {},</if>",
            c.sql(),
            c.placeholder(&value)
        ));
    }
    lines.push("</set>".into());
    lines.push(format!(
        "where {} = {}",
        key.sql(),
        key.placeholder(&format!("{prefix}{property}"))
    ));
    Some(Draft {
        returns: "int".into(),
        tag: "update",
        rows: Rows::None,
        lines,
    })
}

fn insert(variant: &str, mapping: &Mapping, params: &mut Params) -> Draft {
    let columns = &mapping.columns;
    let names = columns
        .iter()
        .map(Column::sql)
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
    let mut lines = Vec::new();
    let mut rows = || {
        let single = crate::syntax::text::to_camel_case(&mapping.entity, false);
        params.add(
            &format!("{single}Collection"),
            &format!("Collection<{}>", mapping.entity),
            Shape::Rows,
        )
    };
    match variant {
        "All" => {
            let prefix = params.row(mapping);
            lines.push(format!("insert into {table}"));
            lines.push(format!("({names})"));
            lines.push("values".into());
            lines.push(format!("({})", values(&prefix)));
        }
        "Selective" => {
            let prefix = params.row(mapping);
            lines.push(format!("insert into {table}"));
            for value in [false, true] {
                if value {
                    lines.push("values".into());
                }
                lines.push("<trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">".into());
                for c in columns {
                    let property = format!("{prefix}{}", c.property);
                    let text = if value {
                        c.placeholder(&property)
                    } else {
                        c.sql()
                    };
                    lines.push(format!("    <if test=\"{property} != null\">{text},</if>"));
                }
                lines.push("</trim>".into());
            }
        }
        "Batch" => {
            let list = rows();
            lines.push(format!("insert into {table} ({names})"));
            lines.push("values".into());
            lines.push(format!(
                "<foreach collection=\"{list}\" item=\"item\" separator=\",\">"
            ));
            lines.push(format!("    ({})", values("item.")));
            lines.push("</foreach>".into());
        }
        "BatchWithAll" => {
            let list = rows();
            lines.push("insert all".into());
            lines.push(format!("<foreach collection=\"{list}\" item=\"item\">"));
            lines.push(format!("    into {table} ({names})"));
            lines.push(format!("    values ({})", values("item.")));
            lines.push("</foreach>".into());
            lines.push("select 1 from dual".into());
        }
        _ => {
            let list = rows();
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
    Draft {
        returns: "int".into(),
        tag: "insert",
        rows: Rows::None,
        lines,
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

/// 注解参数里的一个字符串。写的是常量、拼接之类看不出值的，返回 `Err`。
fn text_arg(annotation: &Annotation, name: &str) -> Result<Option<String>, ()> {
    let Some(value) = annotation.arg(name).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.extend(chars.next()),
            '"' => return Err(()),
            _ => out.push(ch),
        }
    }
    if !annotation.args.contains(&format!("\"{value}\"")) {
        return Err(());
    }
    Ok(Some(out.trim().to_owned()).filter(|value| !value.is_empty()))
}

/// 去掉列名、表名两边的引号；本来没有引号时返回 `None`。
fn unquoted(name: &str) -> Option<&str> {
    [('`', '`'), ('"', '"'), ('[', ']')]
        .into_iter()
        .find_map(|(open, close)| name.strip_prefix(open)?.strip_suffix(close))
        .filter(|name| !name.is_empty())
}

/// 不含 schema 和引号的表名，用来比较。
pub fn bare_table(name: &str) -> &str {
    let last = name.rsplit('.').next().unwrap_or(name).trim();
    unquoted(last).unwrap_or(last)
}

/// `@TableName` 或 JPA `@Table` 写明的表名，带上 schema。注解里是常量时返回 `Err`。
pub fn declared_table(java: &JavaType) -> Result<Option<String>, ()> {
    for (annotation, name) in [("TableName", "value"), ("Table", "name")] {
        let Some(annotation) = java.annotations.iter().find(|a| a.name == annotation) else {
            continue;
        };
        if let Some(table) = text_arg(annotation, name)? {
            return Ok(Some(match text_arg(annotation, "schema")? {
                Some(schema) => format!("{schema}.{table}"),
                None => table,
            }));
        }
    }
    Ok(None)
}

/// MyBatis-Plus 由属性名、类名推出的列名和表名：首字母以外的每个大写字母前都加下划线。
/// 和 `camel_to_snake` 的差别在连续大写：`planAQty` 是 `plan_a_qty`。
pub fn plus_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (at, ch) in name.char_indices() {
        if ch.is_uppercase() && at > 0 {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

fn uses_plus(java: &JavaType) -> bool {
    java.imports
        .iter()
        .any(|i| i.starts_with("com.baomidou.mybatisplus."))
}

/// 字段不对应列：静态、transient 或 `exist = false`。
fn is_skipped(text: &str, field: &crate::syntax::java::Field) -> bool {
    let head = &text[field.start..field.name_start];
    let modifier = |word: &str| head.split_whitespace().any(|w| w == word);
    modifier("static")
        || modifier("transient")
        || field.annotation("Transient").is_some()
        || field
            .annotation("TableField")
            .is_some_and(|a| a.arg("exist") == Some("false"))
}

fn columns_of(text: &str, java: &JavaType, plus: bool) -> Vec<Column> {
    java.fields
        .iter()
        .filter(|f| !is_skipped(text, f))
        .map(|f| {
            let written = ["TableId", "TableField", "Column"]
                .iter()
                .filter_map(|a| f.annotation(a))
                .find_map(annotated_column);
            let quoted = written.clone().filter(|name| unquoted(name).is_some());
            let column = match &written {
                Some(name) => unquoted(name).unwrap_or(name).to_owned(),
                None if plus => plus_name(&f.name),
                None => camel_to_snake(&f.name),
            };
            Column {
                property: f.name.clone(),
                column,
                quoted,
                ty: f.ty.clone(),
                type_handler: f
                    .annotation("TableField")
                    .and_then(|a| a.arg("typeHandler"))
                    .and_then(|class| class.strip_suffix(".class"))
                    .map(|class| qualified(java, class.trim())),
            }
        })
        .collect()
}

/// 注解里的列名：`@TableField("x")`、`value = "x"` 或 `name = "x"`；`fill = …` 之类不算。
fn annotated_column(annotation: &Annotation) -> Option<String> {
    ["value", "name"]
        .iter()
        .find_map(|key| text_arg(annotation, key).ok().flatten())
}

/// 实体里引用的类的全限定名。通配 import 有好几个、分不清时原样返回，
/// MyBatis 启动时会指出这个类找不到。
fn qualified(java: &JavaType, class: &str) -> String {
    let suffix = format!(".{class}");
    if class.contains('.') {
        return class.to_owned();
    }
    if let Some(import) = java.imports.iter().find(|i| i.ends_with(&suffix)) {
        return import.clone();
    }
    let mut packages = java
        .imports
        .iter()
        .filter_map(|i| i.strip_suffix(".*"))
        .filter(|package| !package.starts_with("java."));
    match (packages.next(), packages.next()) {
        (Some(_), Some(_)) => class.to_owned(),
        (Some(package), None) => format!("{package}{suffix}"),
        _ if java.package.is_empty() => class.to_owned(),
        _ => format!("{}{suffix}", java.package),
    }
}

/// 类里的 `@TableLogic` 字段。
fn logic_of(java: &JavaType) -> Option<Logic> {
    let (field, annotation) = java
        .fields
        .iter()
        .find_map(|f| Some((f, f.annotation("TableLogic")?)))?;
    let value = |name| text_arg(annotation, name).ok().flatten();
    let (kept, deleted) = (value("value"), value("delval"));
    let assumed = kept.is_none() || deleted.is_none();
    // 布尔字段用 0/1 在 PostgreSQL 上是类型错误，写 true/false 两边都认。
    let boolean = base_type(&field.ty).eq_ignore_ascii_case("boolean");
    let defaults = if boolean {
        ["false", "true"]
    } else {
        ["0", "1"]
    };
    // 和 MyBatis-Plus 一样：字符串字段的值加单引号，其他原样写进 SQL。
    let literal = |value: String| match base_type(&field.ty) {
        "String" => format!("'{value}'"),
        _ => value.replace('<', "&lt;"),
    };
    let is_null = |value: &str| value.eq_ignore_ascii_case("null");
    let kept = kept.unwrap_or_else(|| defaults[0].to_owned());
    let deleted = deleted.unwrap_or_else(|| defaults[1].to_owned());
    Some(Logic {
        property: field.name.clone(),
        kept: if is_null(&kept) {
            "is null".into()
        } else {
            format!("= {}", literal(kept))
        },
        deleted: if is_null(&deleted) {
            "null".into()
        } else {
            literal(deleted)
        },
        assumed,
    })
}

/// 列的类型里用到、又是这个类自己声明的内部类型，多是枚举。
fn nested_types(text: &str, java: &JavaType) -> Vec<String> {
    let masked = mask_java(text);
    let body = masked.get(java.body_start..java.body_end).unwrap_or("");
    let words: Vec<_> = body
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|w| !w.is_empty())
        .collect();
    words
        .windows(2)
        .filter(|pair| matches!(pair[0], "enum" | "class" | "interface" | "record"))
        .map(|pair| format!("{}.{}", java.fqn, pair[1]))
        .collect()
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

/// 一个 resultMap 写了的 `<id>` / `<result>`。
#[derive(Default)]
struct ResultRows<'a> {
    /// 自己的在前，继承来的在后。
    tags: Vec<&'a str>,
    /// 父级在别的文件里，不知道还写了哪些。
    partial: bool,
}

fn result_rows<'a>(xml: &'a str, id: &'a str) -> ResultRows<'a> {
    let namespace = tags(xml, "mapper")
        .next()
        .and_then(|(tag, _)| attribute(tag, "namespace"));
    let mut rows = ResultRows::default();
    let mut next = Some(id);
    let mut seen = Vec::new();
    while let Some(id) = next.filter(|id| !seen.contains(id)) {
        seen.push(id);
        let Some((tag, after)) =
            tags(xml, "resultMap").find(|(tag, _)| attribute(tag, "id") == Some(id))
        else {
            rows.partial = true;
            break;
        };
        if !tag.ends_with('/') {
            let body = after.split("</resultMap>").next().unwrap_or("");
            rows.tags.extend(own_columns(body));
        }
        next = attribute(tag, "extends").map(|parent| match parent.rsplit_once('.') {
            Some((of, id)) if namespace == Some(of) => id,
            _ => parent,
        });
    }
    rows
}

/// 列名以 XML 里的 resultMap 为准，返回它写了哪些。
fn apply_xml<'a>(mapping: &mut Mapping, xml: &'a str) -> ResultRows<'a> {
    let ids: Vec<_> = tags(xml, "resultMap")
        .filter(|(tag, _)| {
            attribute(tag, "type").is_some_and(|t| {
                t == mapping.entity_fqn || t.rsplit('.').next() == Some(mapping.entity.as_str())
            })
        })
        .filter_map(|(tag, _)| attribute(tag, "id"))
        .collect();
    let base = ids.iter().find(|id| **id == "BaseResultMap");
    let id = base.or(ids.first()).copied();
    let rows = id.map(|id| result_rows(xml, id)).unwrap_or_default();
    mapping.result_map = id.map(str::to_owned);
    // 自己写的盖过继承来的。
    for row in rows.tags.iter().rev() {
        if let (Some(column), Some(property)) =
            (attribute(row, "column"), attribute(row, "property"))
            && let Some(field) = mapping.columns.iter_mut().find(|c| c.property == property)
        {
            // resultMap 里写的是结果集的列名，没有引号；还是同一列时保留实体里带引号的写法。
            if field.quoted.is_none() || !field.column.eq_ignore_ascii_case(column) {
                field.quoted = None;
                field.column = column.to_owned();
            }
            if let Some(handler) = attribute(row, "typeHandler") {
                field.type_handler = Some(handler.to_owned());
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
    rows
}

/// 不用 MyBatis-Plus 的实体里，关联对象、查询条件和列写在一起，没有标记，SQL 里带上它们就执行不了。
///
/// resultMap 写了的一定算列，没写的不一定不是：和属性同名的列 MyBatis 会自动对应，常常不写。
/// 写了不到一半的，看不出什么；写了一半以上的，没写的同名字段在这个文件里用到了才算。
fn keep_columns(project: &Project, mapping: &mut Mapping, xml: &str, rows: &ResultRows) {
    let listed = |column: &Column| {
        let mut tags = rows.tags.iter();
        tags.any(|tag| attribute(tag, "property") == Some(&column.property))
    };
    let used = |name: &str| {
        let mut words = xml.split(|c: char| !c.is_alphanumeric() && c != '_');
        words.any(|word| word.eq_ignore_ascii_case(name))
    };
    let all = std::mem::take(&mut mapping.columns);
    let mut kept = all.clone();
    kept.retain(|column| listed(column) || !is_related(project, mapping, column));
    if !rows.partial && kept.iter().filter(|column| listed(column)).count() * 2 >= kept.len() {
        kept.retain(|column| {
            let same_name = column.column.eq_ignore_ascii_case(&column.property);
            listed(column) || (same_name && used(&column.column))
        });
    }
    let dropped = all.into_iter().map(|column| column.property);
    mapping
        .skipped
        .extend(dropped.filter(|property| !kept.iter().any(|c| c.property == *property)));
    mapping.columns = kept;
}

/// 存不进一列的类型：数组、集合、Map 和项目里的其他类。枚举可以，有 typeHandler 的都可以。
fn is_related(project: &Project, mapping: &Mapping, column: &Column) -> bool {
    let ty = column.ty.trim();
    let base = base_type(ty);
    if column.type_handler.is_some() {
        return false;
    }
    if ty.ends_with(']') {
        return !matches!(base, "byte" | "Byte");
    }
    if ty.contains('<') || matches!(base, "List" | "Set" | "Map" | "Collection") {
        return true;
    }
    let is_object = |fqn: &String| {
        // 分不清来自哪个通配 import 的，不去找。
        !fqn.ends_with('*')
            && find_java_from(project, fqn, None).is_some_and(|(_, java)| java.kind != "enum")
    };
    !is_scalar(base) && imports_for(project, base, mapping).iter().any(is_object)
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
    let mut mapping = entity_mapping_from(project, &name, Some(java))?;
    let xml = xml.unwrap_or("");
    let rows = apply_xml(&mut mapping, xml);
    if !mapping.plus {
        keep_columns(project, &mut mapping, xml, &rows);
    }
    Some(mapping)
}

/// 实体自身的映射：表名、字段（含父类里的 id、createTime 等公共字段）。
pub fn entity_mapping(project: &Project, name: &str) -> Option<Mapping> {
    entity_mapping_from(project, name, None)
}

/// 同上，`from` 是引用实体的类型：同名实体按它的 import 和包区分。
fn entity_mapping_from(project: &Project, name: &str, from: Option<&JavaType>) -> Option<Mapping> {
    let (path, entity) = find_java_from(project, name, from)?;
    let text = project.read_file(&path).ok()?;
    let plus = uses_plus(&entity) || from.is_some_and(|java| extends_plus(project, java));
    Some(mapping_of(project, &text, entity, plus))
}

/// 由实体源码得到映射，会去找它的父类。`plus`：列名按 MyBatis-Plus 的规则推。
pub fn mapping_of(project: &Project, text: &str, entity: JavaType, plus: bool) -> Mapping {
    let table = match declared_table(&entity) {
        Ok(Some(table)) => table,
        Ok(None) if plus => plus_name(&entity.name),
        Ok(None) => table_of(&entity, ""),
        Err(()) => String::new(),
    };
    let mut mapping = Mapping {
        entity: entity.name.clone(),
        entity_fqn: entity.fqn.clone(),
        table,
        plus,
        ..Mapping::default()
    };
    add_fields(&mut mapping, text, &entity, plus);
    let mut child = entity;
    for _ in 0..3 {
        let Some((path, java)) = child
            .superclass
            .as_deref()
            .and_then(|parent| find_java_from(project, parent, Some(&child)))
        else {
            break;
        };
        let Ok(text) = project.read_file(&path) else {
            break;
        };
        add_fields(&mut mapping, &text, &java, plus);
        child = java;
    }
    mapping
}

/// 加上一个类自己的字段；子类先加，同名的以子类为准。
fn add_fields(mapping: &mut Mapping, text: &str, java: &JavaType, plus: bool) {
    for column in columns_of(text, java, plus) {
        if !mapping
            .columns
            .iter()
            .any(|c| c.property == column.property)
            && !mapping.skipped.contains(&column.property)
        {
            mapping.columns.push(column);
        }
    }
    let skipped = java.fields.iter().filter(|f| is_skipped(text, f));
    mapping.skipped.extend(skipped.map(|f| f.name.clone()));
    mapping.key = mapping.key.take().or_else(|| key_of(java));
    mapping.logic = mapping.logic.take().or_else(|| logic_of(java));
    mapping.entity_imports.extend(java.imports.iter().cloned());
    mapping.entity_packages.push(java.package.clone());
    mapping.nested_types.extend(nested_types(text, java));
}

fn key_of(java: &JavaType) -> Option<String> {
    java.fields
        .iter()
        .find(|f| f.annotation("TableId").is_some())
        .map(|f| f.name.clone())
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
    let xml = if extends_plus(&project, java) {
        None
    } else {
        crate::project::xml_files::find_xml_text(&project, java).map(|(_, text)| text)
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
/// 没有 XML 时新建一个，其中已经带有声明过的方法的语句，这时没有别的编辑。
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
    let method = java
        .methods
        .iter()
        .find(|m| bare.is_none() && m.name == name && m.is_abstract());
    let plan = |xml: Option<&str>| plan(project, text, &java, method, name, xml);
    let (xml_path, xml) = match crate::project::xml_files::find_xml_text(project, &java) {
        Some(found) => found,
        None => {
            // 先确认生成得出来，再新建文件。
            plan(None)?;
            let xml_path = crate::codegen::ensure_mapper_xml(project, path, &java)?;
            let xml = project.read_file(&xml_path)?;
            if has_statement(&xml, name) {
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisX",
                    &tr!(
                        "已创建 {xml_path}，其中包含语句 {name}",
                        "Created {xml_path} with the statement {name}"
                    ),
                );
                return Ok(Vec::new());
            }
            (xml_path, xml)
        }
    };
    if has_statement(&xml, name) {
        return Err(Error::Invalid(tr!(
            "{xml_path} 里已经有 {name} 语句",
            "{xml_path} already has the statement {name}"
        )));
    }
    let (mapping, generated) = plan(Some(&xml))?;

    let mut out = Vec::new();
    if let Some((start, end)) = bare {
        let declaration = format!("{} {name}({});", generated.returns, generated.params);
        let (declaration, import) = import_edit(project, text, &java, &mapping, declaration);
        let mut java_edits = vec![TextEdit {
            range: range(text, start, end),
            text: declaration,
        }];
        java_edits.extend(import);
        out.push((path.to_owned(), java_edits));
    }
    let edit = append_statement(&xml, &xml_path, &generated.xml)?;
    out.push((xml_path, vec![edit]));
    Ok(out)
}

fn has_statement(xml: &str, name: &str) -> bool {
    parse_mapper(xml).is_some_and(|m| m.statement(name).is_some())
}

/// 要生成的语句，生成不了时说明原因。
fn plan(
    project: &Project,
    text: &str,
    java: &JavaType,
    method: Option<&Method>,
    name: &str,
    xml: Option<&str>,
) -> Result<(Mapping, Generated), Error> {
    let mapping = mapping_for(project, java, xml).ok_or_else(|| {
        Error::Invalid(tr!(
            "找不到实体类：请让 Mapper 继承 BaseMapper<实体>，或在 XML 里声明 resultMap",
            "No entity class was found. Extend BaseMapper<Entity> or declare a resultMap in the XML"
        ))
    })?;
    if mapping.table.is_empty() {
        return Err(Error::Invalid(tr!(
            "{} 的表名在注解里是常量，看不出是哪张表",
            "The table name of {} is a constant in its annotation, so the table is unknown",
            mapping.entity
        )));
    }
    let generated = match method {
        Some(method) => generate_for(project, text, java, method, &mapping),
        None => generate(name, &mapping).ok_or(Refusal::Name),
    };
    let generated = generated.map_err(|refusal| {
        Error::Invalid(match refusal {
            Refusal::Name => match mapping.skipped.iter().find(|p| needs(name, p, &mapping)) {
                Some(property) => tr!(
                    "无法从方法名 {name} 推导 SQL：{property} 不是列（标了 exist = false，或者 resultMap 里没有写）",
                    "No SQL can be derived from the method name {name}: {property} is not a column (it is marked exist = false, or the resultMap does not list it)"
                ),
                None => tr!(
                    "无法从方法名 {name} 推导 SQL：字段名要与 {} 的属性一致",
                    "No SQL can be derived from the method name {name}: field names must match the properties of {}",
                    mapping.entity
                ),
            },
            Refusal::Params(wanted) => tr!(
                "{name} 的参数和方法名对不上，按方法名需要的是：({wanted})。请改成一致，或手写 SQL",
                "The parameters of {name} do not match its name, which needs ({wanted}). Make them match, or write the SQL by hand"
            ),
            Refusal::Returns => tr!(
                "{name} 的返回类型 {} 装不下按方法名查出来的内容，请修改返回类型，或手写 SQL",
                "The return type {} of {name} cannot hold what its name selects. Change the return type, or write the SQL by hand",
                method.map_or("", |m| m.return_type.as_str())
            ),
        })
    })?;
    Ok((mapping, generated))
}

/// 名字推导不出 SQL，只是因为 `property` 不是列。
fn needs(name: &str, property: &str, mapping: &Mapping) -> bool {
    let mut mapping = mapping.clone();
    mapping.columns.push(Column {
        property: property.to_owned(),
        column: property.to_owned(),
        ..Column::default()
    });
    generate(name, &mapping).is_some()
}

/// 在 `</mapper>` 前加一条语句。
pub fn append_statement(xml: &str, path: &str, statement: &str) -> Result<TextEdit, Error> {
    let at = xml
        .rfind("</mapper>")
        .ok_or_else(|| Error::Invalid(tr!("{path} 里没有 </mapper>", "{path} has no </mapper>")))?;
    let at = xml[..at].trim_end().len();
    Ok(TextEdit {
        range: range(xml, at, at),
        text: with_eol(xml, &format!("\n\n{statement}")),
    })
}

/// 插入的内容跟随文件的换行符。没打开的文件读到的是原文，Windows 上多是 CRLF。
pub fn with_eol(file: &str, insert: &str) -> String {
    if file.contains("\r\n") {
        insert.replace('\n', "\r\n")
    } else {
        insert.to_owned()
    }
}

fn find_bare(text: &str, name: &str) -> Option<(usize, usize)> {
    text.match_indices(name)
        .find_map(|(at, _)| bare_name(text, at).filter(|&(s, e)| s == at && e == at + name.len()))
        .filter(|&(_, end)| !text[end..].trim_start().starts_with('('))
}

/// 声明里用到的类型要 import 什么；和接口里已有的短名撞上时改用全限定名。
fn import_edit(
    project: &Project,
    text: &str,
    java: &JavaType,
    mapping: &Mapping,
    declaration: String,
) -> (String, Option<TextEdit>) {
    let mut wanted: Vec<String> = Vec::new();
    let mut out = String::new();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let mut rest = declaration.as_str();
    while let Some(start) = rest.find(part) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let word = &rest[..rest.find(|c| !part(c)).unwrap_or(rest.len())];
        rest = &rest[word.len()..];
        // 小写开头的是方法名、参数名、基本类型，或者已经写了包名。
        let head = word.split('.').next().unwrap_or(word);
        let imports = if head.starts_with(char::is_uppercase) {
            imports_for(project, head, mapping)
        } else {
            Vec::new()
        };
        match imports.as_slice() {
            [fqn] if is_taken(java, fqn) => {
                out.push_str(fqn);
                out.push_str(&word[head.len()..]);
            }
            _ => {
                out.push_str(word);
                wanted.extend(imports);
            }
        }
    }
    out.push_str(rest);
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let import = add_imports(text, java, &wanted);
    (out, import)
}

/// 短名已经被别的 import 或接口自己占用，再 import 一个同名的编译不过。
pub fn is_taken(java: &JavaType, fqn: &str) -> bool {
    let simple = fqn.rsplit('.').next().unwrap_or(fqn);
    let suffix = format!(".{simple}");
    java.name == simple
        || java
            .imports
            .iter()
            .any(|i| i != fqn && simple != "*" && i.ends_with(&suffix))
}

/// 实体里通过 `import java.util.*` 用到的常见类型。
const JDK: &[(&str, &[&str])] = &[
    (
        "java.util",
        &[
            "Date",
            "UUID",
            "List",
            "Set",
            "Map",
            "Collection",
            "Calendar",
            "Locale",
            "Currency",
        ],
    ),
    ("java.math", &["BigDecimal", "BigInteger"]),
    (
        "java.time",
        &[
            "LocalDate",
            "LocalDateTime",
            "LocalTime",
            "Instant",
            "OffsetDateTime",
            "OffsetTime",
            "ZonedDateTime",
            "Duration",
            "Year",
            "YearMonth",
        ],
    ),
    ("java.sql", &["Timestamp", "Date", "Time", "Blob", "Clob"]),
];

/// 实体字段的类型 `word` 在 Mapper 里要怎么 import。
fn imports_for(project: &Project, word: &str, mapping: &Mapping) -> Vec<String> {
    match word {
        "Param" => return vec![PARAM.into()],
        "Collection" | "List" => return vec![format!("java.util.{word}")],
        "String" | "Integer" | "Long" | "Short" | "Byte" | "Double" | "Float" | "Boolean"
        | "Character" | "Object" | "Number" => return Vec::new(),
        _ if word == mapping.entity => return vec![mapping.entity_fqn.clone()],
        // 父类的类型参数（`BaseEntity<T>` 的 `T`）不是类。
        _ if word.len() == 1 => return Vec::new(),
        _ => {}
    }
    let suffix = format!(".{word}");
    let written = |list: &[String]| list.iter().find(|i| i.ends_with(&suffix)).cloned();
    if let Some(fqn) = written(&mapping.nested_types).or_else(|| written(&mapping.entity_imports)) {
        return vec![fqn];
    }
    let wildcards: Vec<_> = mapping
        .entity_imports
        .iter()
        .filter_map(|i| i.strip_suffix(".*"))
        .collect();
    // 同包的类不用 import，优先于通配 import。
    for package in &mapping.entity_packages {
        let from = JavaType {
            package: package.clone(),
            imports: mapping.entity_imports.clone(),
            ..JavaType::default()
        };
        if let Some((_, found)) = find_java_from(project, word, Some(&from))
            && (found.package == *package || wildcards.contains(&found.package.as_str()))
        {
            return vec![found.fqn];
        }
    }
    if let Some((package, _)) = JDK
        .iter()
        .find(|(package, names)| wildcards.contains(package) && names.contains(&word))
    {
        return vec![format!("{package}{suffix}")];
    }
    if !wildcards.is_empty() {
        // 不知道来自哪个通配 import，照实体的写法全带上，含义和实体里一样。
        return wildcards
            .iter()
            .map(|package| format!("{package}.*"))
            .collect();
    }
    match mapping.entity_packages.first() {
        Some(package) if !package.is_empty() => vec![format!("{package}{suffix}")],
        _ => Vec::new(),
    }
}

pub const PARAM: &str = "org.apache.ibatis.annotations.Param";

/// 补上 `fqns` 里还没有的 import；都有时返回 `None`。
pub fn add_imports(text: &str, java: &JavaType, fqns: &[&str]) -> Option<TextEdit> {
    let mut wanted: Vec<&str> = Vec::new();
    for fqn in fqns {
        let (package, _) = fqn.rsplit_once('.').unwrap_or(("", fqn));
        let known = package.is_empty()
            || package == java.package
            || java
                .imports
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
        text: with_eol(text, &new_text),
    })
}

#[cfg(test)]
#[path = "smartjpa_tests.rs"]
mod tests;
