//! 方法名怎么读：`selectByIdAndAgeAfter` 拆成动词、列和条件，也用来补全。
use crate::codegen::method_name::mapping::Column;
use std::collections::BTreeSet;

pub const SELECT: &[&str] = &["select", "get", "look", "find", "list", "search", "query"];

pub const UPDATE: &[&str] = &["update", "modify", "set"];

pub const DELETE: &[&str] = &["delete", "del", "cancel"];

pub const INSERT: &[&str] = &["insert", "add", "new"];

/// 长的在前：`BatchWithAll` 不能先被 `Batch` 截走。
pub const INSERT_KINDS: &[&str] = &[
    "BatchWithUnion",
    "BatchWithAll",
    "Selective",
    "Batch",
    "All",
];

pub const SUFFIXES: &[&str] = &[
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Select,
    Count,
    Update,
    Delete,
    Insert,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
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
pub enum Token {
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

pub fn next(state: State, columns: &[Column]) -> Vec<(String, Token, State)> {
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

pub fn walk(state: State, rest: &str, columns: &[Column], path: &mut Vec<Token>) -> bool {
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
