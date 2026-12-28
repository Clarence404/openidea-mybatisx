//! 将 MyBatis 系列 JDBC 日志还原为可阅读的 SQL；不执行查询。
use std::collections::{BTreeMap, HashMap};

use openidea_plugin::{Error, host};

#[derive(Clone, Debug)]
pub struct ParsedStatement {
    pub preparing: String,
    pub parameters: String,
    pub executable_sql: String,
    /// 识别出的日志格式（mybatis / hibernate / p6spy / log4jdbc / druid）。
    pub format: &'static str,
}

/// 批量解析结果：单条失败不会中断整批还原，错误按条目给出。
#[derive(Clone, Debug, Default)]
pub struct ParseOutcome {
    pub entries: Vec<ParsedStatement>,
    pub errors: Vec<String>,
}

pub fn convert_clipboard() -> Result<String, Error> {
    let content = host::read_clipboard()
        .map_err(|_| {
            Error::Invalid(
                tr!("未授权读取剪贴板：请在 设置 → 插件 → MyBatisX → 权限 中允许 clipboard.read", "Reading the clipboard is not allowed. Allow clipboard.read in Settings > Plugins > MyBatisX > Permissions"),
            )
        })?
        .text
        .ok_or_else(|| Error::Invalid(tr!("剪贴板没有文本", "The clipboard has no text")))?;
    let (sql, errors) = convert(&content)?;
    // 复制的只有还原成功的 SQL；没还原的在提示里说清楚。
    let failed = if errors.is_empty() {
        String::new()
    } else {
        tr!(
            "有 {} 条没有还原：\n{}\n\n",
            "{} statements were not restored:\n{}\n\n",
            errors.len(),
            errors.join("\n")
        )
    };
    // 还原结果本身有价值，剪贴板写权限缺失时用对话框展示，避免整条命令失败。
    if host::copy_to_clipboard(&sql).is_ok() {
        return Ok(failed + &sql);
    }
    host::input_multiline(
        &tr!(
            "MyBatisX SQL 日志还原（未授权写入剪贴板，可手动复制）",
            "MyBatisX SQL log (the clipboard is not allowed, copy it by hand)"
        ),
        Some(&sql),
    )?;
    Ok(failed
        + &tr!(
            "已还原 SQL；剪贴板未授权，未自动复制",
            "SQL restored. It was not copied because the clipboard is not allowed"
        ))
}

/// 还原成功的 SQL 和失败的说明；一条都没成功时才算失败。
pub fn convert(log: &str) -> Result<(String, Vec<String>), Error> {
    let outcome = parse_entries_detailed(log)?;
    if outcome.entries.is_empty() {
        return Err(Error::Invalid(outcome.errors.join("\n")));
    }
    let sql = outcome
        .entries
        .into_iter()
        .map(|entry| entry.executable_sql)
        .collect::<Vec<_>>()
        .join(";\n");
    Ok((sql, outcome.errors))
}

/// 简单调用入口：遇到错误条目时直接失败并返回首条错误。
#[allow(dead_code)]
pub fn parse_entries(log: &str) -> Result<Vec<ParsedStatement>, Error> {
    let outcome = parse_entries_detailed(log)?;
    if let Some(error) = outcome.errors.first() {
        return Err(Error::Invalid(error.clone()));
    }
    Ok(outcome.entries)
}

#[derive(Clone, Debug)]
enum ParamInput {
    /// MyBatis 风格的 `value(Type), value(Type)` 文本。
    MyBatis(String),
    /// Hibernate binding 日志逐条收集到的（原始值, 类型）。
    Typed(Vec<(String, String)>),
    /// 直接打印的 SQL 字面量列表。
    Literals(String),
    /// Druid 的 `Parameters : [...]` 与 `Types : [...]`；值不带引号，要靠类型判断。
    Druid(String, String),
}

/// 日志里的一条语句；批量执行时一条语句有多组参数。
#[derive(Clone, Debug)]
struct Statement {
    /// 日志行前缀里的线程、logger，用来认出哪组参数是它的。
    key: String,
    format: &'static str,
    sql: String,
    runs: Vec<ParamInput>,
    /// 正在收集的一组 Hibernate 参数。
    bindings: BTreeMap<usize, (String, String)>,
    /// 几条语句交错在一起，分不清参数是谁的。
    ambiguous: bool,
}

impl Statement {
    fn waiting(&self) -> bool {
        self.runs.is_empty() && self.bindings.is_empty() && has_placeholder(&self.sql)
    }

    fn close_bindings(&mut self) {
        if !self.bindings.is_empty() {
            let values = std::mem::take(&mut self.bindings).into_values().collect();
            self.runs.push(ParamInput::Typed(values));
        }
    }
}

/// 跨行的内容最多收这么长：残缺的日志永远等不到结尾，一直收下去会超时。
const MAX_VALUE: usize = 64 * 1024;

/// 跨行的内容：上一行还没说完，后面的行接着算它的。
#[derive(Default)]
enum Open {
    #[default]
    None,
    /// 语句的 SQL；`indented` 时只接受缩进的行（Hibernate 的 format_sql）。
    Sql {
        at: usize,
        indented: bool,
    },
    /// 参数值里有换行。
    Params(usize),
    Binding(String),
    /// p6spy 的多行格式：下一行起是带 `?` 的 SQL 和填好值的 SQL，以分号结束。
    P6spy(String),
}

#[derive(Default)]
struct Parser {
    statements: Vec<Statement>,
    open: Open,
    /// Druid 日志没有截到 `created.` 那行时先到的参数。
    orphans: HashMap<String, ParamInput>,
}

/// 解析日志中的全部语句；失败条目记录在第 N 条错误里而不影响其他条目。
pub fn parse_entries_detailed(log: &str) -> Result<ParseOutcome, Error> {
    let mut parser = Parser::default();
    for line in log.lines() {
        if !parser.continues(line) {
            parser.line(line);
        }
    }
    let outcome = parser.finish();
    if outcome.entries.is_empty() && outcome.errors.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到 Preparing/Parameters、Hibernate、p6spy、log4jdbc 或 Druid 日志",
            "No Preparing/Parameters, Hibernate, p6spy, log4jdbc or Druid log was found"
        )));
    }
    Ok(outcome)
}

impl Parser {
    fn start(&mut self, format: &'static str, key: String, sql: &str) -> usize {
        self.statements.push(Statement {
            key,
            format,
            sql: sql.trim().to_owned(),
            runs: Vec::new(),
            bindings: BTreeMap::new(),
            ambiguous: false,
        });
        self.statements.len() - 1
    }

    /// 这一行是不是上一行没说完的内容。
    fn continues(&mut self, line: &str) -> bool {
        let open = std::mem::take(&mut self.open);
        if matches!(open, Open::None) || starts_record(line) {
            return false;
        }
        match open {
            Open::None => false,
            Open::Sql { at, indented } => {
                // log4jdbc 在 SQL 后面另起一行写耗时。
                if line.trim_start().starts_with("{executed in") {
                    return true;
                }
                if line.trim().is_empty() || (indented && !line.starts_with(char::is_whitespace)) {
                    return false;
                }
                let sql = &mut self.statements[at].sql;
                if sql.is_empty() {
                    sql.push_str(line.trim());
                } else {
                    sql.push('\n');
                    sql.push_str(line.trim_end());
                }
                self.open = Open::Sql { at, indented };
                true
            }
            Open::Params(at) => {
                let statement = &mut self.statements[at];
                let expected = placeholder_positions(&statement.sql).len();
                if let Some(ParamInput::MyBatis(text)) = statement.runs.last_mut() {
                    text.push('\n');
                    text.push_str(line);
                    // 参数以 `(类型)` 或 null 结束，别的行不用重新解析。
                    let line = line.trim_end();
                    let ends = line.ends_with("null")
                        || line
                            .strip_suffix(')')
                            .and_then(|line| line.rsplit_once('('))
                            .is_some_and(|(_, kind)| is_type_name(kind));
                    let complete = ends && split_params(text, expected).is_some();
                    if text.len() < MAX_VALUE && !complete {
                        self.open = Open::Params(at);
                    }
                }
                true
            }
            Open::Binding(text) => {
                self.binding(format!("{text}\n{line}"));
                true
            }
            Open::P6spy(text) => {
                let text = format!("{text}\n{line}");
                match text.trim_end().strip_suffix(';') {
                    Some(whole) => {
                        let sql = filled_sql(whole.trim(), '\n').to_owned();
                        self.start("p6spy", String::new(), &sql);
                    }
                    None if text.len() < MAX_VALUE => self.open = Open::P6spy(text),
                    None => {}
                }
                true
            }
        }
    }

    fn line(&mut self, line: &str) {
        if let Some((prefix, rest)) = line.split_once("Preparing:") {
            self.start("mybatis", log_key(prefix), rest);
            return;
        }
        if let Some((prefix, rest)) = line.split_once("Parameters:") {
            self.params(&log_key(prefix), rest.strip_prefix(' ').unwrap_or(rest));
            return;
        }
        // Hibernate 5/6：`Hibernate: select ... ?` 或 `org.hibernate.SQL : select ... ?`，
        // 后面跟若干 binding parameter 行；开了 format_sql 时 SQL 从下一行开始。
        if let Some((prefix, rest)) = hibernate_sql(line) {
            let at = self.start("hibernate", hibernate_key(prefix), rest);
            if rest.trim().is_empty() {
                self.open = Open::Sql { at, indented: true };
            }
            return;
        }
        if line.contains("binding parameter") {
            self.binding(line.to_owned());
            return;
        }
        if let Some(at) = line.find("{conn-")
            && let Some((ids, message)) = line[at + 1..].split_once('}')
            && self.druid(ids, message.trim())
        {
            return;
        }
        // MyBatis-Plus 的 P6SpyLogger 用全角冒号。
        if let Some(rest) = ["Execute SQL：", "Execute SQL:"]
            .iter()
            .find_map(|label| line.split_once(label).map(|(_, rest)| rest))
        {
            self.start("p6spy", String::new(), rest);
            return;
        }
        for logger in ["jdbc.sqlonly", "jdbc.sqltiming"] {
            if let Some((_, rest)) = line.split_once(logger)
                && let Some(sql) = sql_after(rest)
            {
                let sql = sql.split("{executed in").next().unwrap_or(sql);
                let at = self.start("log4jdbc", logger.into(), sql);
                self.open = Open::Sql {
                    at,
                    indented: false,
                };
                return;
            }
        }
        // `... | SQL: select ...`；异常信息里的 `### SQL:` 从来不带参数，那条语句前面已经打过。
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("sql:")
            && !line.contains("###")
            && starts_sql(&line[pos + 4..])
        {
            self.start("log4jdbc", String::new(), &line[pos + 4..]);
            return;
        }
        // p6spy：`时间|耗时|statement|connection N|url ...|带 ? 的 SQL|填好值的 SQL`。
        if let Some(rest) = p6spy_statement(line) {
            if rest.is_empty() {
                self.open = Open::P6spy(String::new());
            } else if let (sql, Some(params)) = split_p6spy_params(rest) {
                let at = self.start("p6spy", String::new(), &sql);
                self.statements[at].runs.push(ParamInput::Literals(params));
            } else {
                self.start("p6spy", String::new(), filled_sql(rest, '|'));
            }
        }
    }

    /// 一行 `Parameters:`。批量执行时一条语句后面有很多行，每行都是一次执行。
    fn params(&mut self, key: &str, text: &str) {
        let Some(at) = self.owner(key) else {
            return;
        };
        let statement = &mut self.statements[at];
        let expected = placeholder_positions(&statement.sql).len();
        if split_params(text, expected).is_none() {
            self.open = Open::Params(at);
        }
        statement.runs.push(ParamInput::MyBatis(text.to_owned()));
    }

    /// 参数属于哪条语句：先看前缀相同的，前缀对不上时只有一条在等参数才算它的。
    fn owner(&mut self, key: &str) -> Option<usize> {
        let mybatis = |s: &Statement| s.format == "mybatis";
        let same = |s: &Statement| mybatis(s) && s.key == key;
        if let Some(last) = self.statements.iter().rposition(same) {
            return Some(self.earlier_owner(last, same));
        }
        let last = self.statements.iter().rposition(mybatis)?;
        if key.is_empty() || self.statements[last].key.is_empty() {
            return Some(last);
        }
        let waiting = self.statements.iter().filter(|s| mybatis(s) && s.waiting());
        (waiting.count() == 1 && self.statements[last].waiting()).then_some(last)
    }

    /// 前缀相同的语句可能不止一条在等参数：日志没打线程名、几个线程又交错在一起。
    fn earlier_owner(&mut self, last: usize, same: impl Fn(&Statement) -> bool) -> usize {
        let waiting: Vec<usize> = (0..last)
            .rev()
            .filter(|&at| same(&self.statements[at]))
            .take_while(|&at| self.statements[at].waiting())
            .collect();
        // SQL 一样时配给谁结果都对，按先后来。
        let twin = |at: &&usize| self.statements[**at].sql == self.statements[last].sql;
        if let Some(at) = waiting.iter().rev().find(twin) {
            return *at;
        }
        // 最后一条已经有参数、前面却还有别的语句在等：这行是谁的说不准。
        if !waiting.is_empty() && !self.statements[last].waiting() {
            for at in waiting {
                self.statements[at].ambiguous = true;
            }
            self.statements[last].ambiguous = true;
        }
        last
    }

    /// 一行 `binding parameter`；值里有换行时等后面的行。
    fn binding(&mut self, text: String) {
        let Some((prefix, _)) = text.split_once("binding parameter") else {
            return;
        };
        let Some((index, value, kind)) = parse_binding(&text) else {
            if text.len() < MAX_VALUE && !text.trim_end().ends_with(']') {
                self.open = Open::Binding(text);
            }
            return;
        };
        let key = hibernate_key(prefix);
        let same = |s: &Statement| {
            s.format == "hibernate" && (s.key == key || s.key.is_empty() || key.is_empty())
        };
        let Some(last) = self.statements.iter().rposition(same) else {
            return;
        };
        let mut at = last;
        if self.statements[last].bindings.contains_key(&index) {
            at = self.earlier_owner(last, same);
            // 序号重新开始：批量执行的下一组参数。
            self.statements[at].close_bindings();
        }
        self.statements[at].bindings.insert(index, (value, kind));
    }

    /// Druid 的日志用 `{conn-1, pstmt-2}` 标明语句，返回是否认识这一行。
    fn druid(&mut self, ids: &str, message: &str) -> bool {
        let key = ids.split(", rs-").next().unwrap_or(ids).trim().to_owned();
        let lower = message.to_ascii_lowercase();
        let known = self
            .statements
            .iter()
            .rposition(|s| s.format == "druid" && s.key == key);
        let after_colon = || message.split_once(':').map_or("", |(_, rest)| rest.trim());
        if lower.starts_with("created.") || lower.starts_with("executed sql") {
            let sql = if lower.starts_with("created.") {
                &message["created.".len()..]
            } else {
                after_colon()
            };
            let at = self.start("druid", key, sql);
            self.open = Open::Sql {
                at,
                indented: false,
            };
        } else if lower.starts_with("parameters") {
            let values = ParamInput::Literals(after_colon().to_owned());
            match known {
                Some(at) => self.statements[at].runs.push(values),
                None => {
                    self.orphans.insert(key, values);
                }
            }
        } else if lower.starts_with("types") {
            let run = match known {
                Some(at) => self.statements[at].runs.last_mut(),
                None => self.orphans.get_mut(&key),
            };
            if let Some(run) = run
                && let ParamInput::Literals(values) = run
            {
                *run = ParamInput::Druid(std::mem::take(values), after_colon().to_owned());
            }
        } else if let Some((_, rest)) = message.split_once("executed. ") {
            // 语句创建时已经记过，这里只补没截到那一行的。
            let sql = rest.split_once(" millis. ").map_or(rest, |(_, sql)| sql);
            if known.is_none() && starts_sql(sql) {
                let run = self.orphans.remove(&key);
                let at = self.start("druid", key, sql);
                self.statements[at].runs.extend(run);
                self.open = Open::Sql {
                    at,
                    indented: false,
                };
            }
        } else {
            return false;
        }
        true
    }

    fn finish(mut self) -> ParseOutcome {
        let mut outcome = ParseOutcome::default();
        for statement in &mut self.statements {
            statement.close_bindings();
        }
        for (at, statement) in self.statements.iter().enumerate() {
            if self
                .statements
                .get(at + 1)
                .is_some_and(|next| printed_twice(statement, next))
            {
                continue;
            }
            let runs: Vec<_> = if statement.runs.is_empty() {
                vec![None]
            } else {
                statement.runs.iter().map(Some).collect()
            };
            if statement.ambiguous {
                let error = tr!(
                    "几个线程的日志交错在一起，又没有线程名，分不清参数属于哪条语句",
                    "Lines of several threads are interleaved without thread names, so the parameters cannot be matched"
                );
                outcome.fail(&statement.sql, &error);
                continue;
            }
            for run in runs {
                match finish_entry(&statement.sql, run, statement.format) {
                    Ok(parsed) => outcome.entries.push(parsed),
                    Err(Error::Invalid(error)) => outcome.fail(&statement.sql, &error),
                    Err(error) => outcome.fail(&statement.sql, &error.to_string()),
                }
            }
        }
        outcome
    }
}

impl ParseOutcome {
    fn fail(&mut self, sql: &str, error: &str) {
        let index = self.entries.len() + self.errors.len() + 1;
        self.errors.push(tr!(
            "第 {index} 条 SQL 还原失败：{error}（{}）",
            "SQL {index} could not be restored: {error} ({})",
            abbreviate(sql, 80)
        ));
    }
}

/// 同一条语句被两个开关各打了一遍：`show-sql` 和 `org.hibernate.SQL`，或 log4jdbc 的两个 logger。
fn printed_twice(statement: &Statement, next: &Statement) -> bool {
    let flat = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
    statement.format == next.format
        && match statement.format {
            "hibernate" => statement.key.is_empty() != next.key.is_empty(),
            "log4jdbc" => statement.key != next.key,
            _ => false,
        }
        && statement.runs.is_empty()
        && flat(&statement.sql) == flat(&next.sql)
}

/// 日志前缀里能区分来源的部分：去掉时间、数字、级别和符号，留下线程和 logger。
fn log_key(prefix: &str) -> String {
    let same_everywhere = |token: &str| {
        let letters = token.trim_matches(|c: char| !c.is_alphabetic());
        // `2026-01-01T10:00:00Z`、`12ms` 里的字母不算名字。
        letters.is_empty()
            || matches!(letters, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR")
            || (token.starts_with(|c: char| c.is_ascii_digit())
                && token
                    .chars()
                    .filter(|c| c.is_alphabetic())
                    .all(|c| matches!(c, 'T' | 'Z' | 'm' | 's')))
    };
    prefix
        .split_whitespace()
        .filter(|token| !same_everywhere(token))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Hibernate 打 SQL 和打参数的 logger 不同，只能按线程配对。
fn hibernate_key(prefix: &str) -> String {
    log_key(prefix)
        .split(' ')
        .filter(|token| !token.contains("hibernate") && !token.starts_with("o.h."))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `Hibernate:` 或 `org.hibernate.SQL` 的一行：前缀和 SQL；SQL 从下一行开始时是空的。
fn hibernate_sql(line: &str) -> Option<(&str, &str)> {
    if let Some((prefix, rest)) = line.split_once("Hibernate:")
        && (rest.trim().is_empty() || starts_sql(rest))
    {
        return Some((prefix, rest));
    }
    let (prefix, rest) = ["org.hibernate.SQL", "o.h.SQL"]
        .iter()
        .find_map(|logger| line.split_once(logger))?;
    match sql_after(rest) {
        Some(sql) => Some((prefix, sql)),
        None if rest.contains(char::is_alphabetic) => None,
        None => Some((prefix, "")),
    }
}

/// logger 名字后面的 SQL，跳过中间的 `:`、`-`、行号之类。
fn sql_after(rest: &str) -> Option<&str> {
    rest.char_indices()
        .filter(|&(at, _)| at == 0 || rest[..at].ends_with(|c: char| c.is_whitespace() || c == ':'))
        .map(|(at, _)| &rest[at..])
        .find(|text| !text.starts_with(char::is_whitespace) && starts_sql(text))
}

/// 开头是 SQL 动词；`slow sql: took 5ms` 不是。
fn starts_sql(text: &str) -> bool {
    let mut text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    while let Some(comment) = text.strip_prefix("/*") {
        text = comment
            .split_once("*/")
            .map_or("", |(_, rest)| rest)
            .trim_start();
    }
    let end = text
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    [
        "select", "insert", "update", "delete", "with", "merge", "replace", "call", "create",
        "alter", "drop", "truncate", "values", "show", "set", "exec", "begin", "declare",
    ]
    .iter()
    .any(|verb| text[..end].eq_ignore_ascii_case(verb))
}

/// 新的一条日志：有我们认识的标记，或以时间、级别、`[` 开头。
fn starts_record(line: &str) -> bool {
    let markers = [
        "Preparing:",
        "Parameters:",
        "Hibernate:",
        "binding parameter",
        "==>",
        "<==",
        "{conn-",
    ];
    let text = line.trim_start();
    let digits = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let mut after = text[digits..].chars();
    let time = digits >= 2
        && after.next().is_some_and(|c| "-:/.".contains(c))
        && after.next().is_some_and(|c| c.is_ascii_digit());
    // `[main] DEBUG …`；参数值里的 JSON 也会以 `[` 开头。
    let thread = text
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(name, after)| {
            name.starts_with(char::is_alphabetic) && after.starts_with(' ')
        });
    markers.iter().any(|marker| line.contains(marker))
        || time
        || thread
        || ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"]
            .iter()
            .any(|level| text.starts_with(level))
        || line.starts_with("\tat ")
}

fn abbreviate(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        text
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
}

/// 解析 Hibernate binding 行，兼容 5.x 与 6.x 两种格式。
/// 5.x：`binding parameter [1] as [VARCHAR] - [foo]`
/// 6.x：`binding parameter (1:VARCHAR) <- [foo]`
fn parse_binding(line: &str) -> Option<(usize, String, String)> {
    let rest = line.split_once("binding parameter")?.1.trim_start();
    let (index, kind, rest) = if let Some(rest) = rest.strip_prefix('(') {
        let (head, rest) = rest.split_once(')')?;
        let (index, kind) = head.split_once(':')?;
        (index, kind, rest)
    } else {
        let (index, rest) = rest.strip_prefix('[')?.split_once(']')?;
        let rest = rest.trim_start().strip_prefix("as ")?.trim_start();
        let (kind, rest) = rest.strip_prefix('[')?.split_once(']')?;
        (index, kind, rest)
    };
    // 值里可能也有方括号，只认最外面的一对。
    let value = rest.split_once('[')?.1.trim_end().strip_suffix(']')?;
    Some((
        index.trim().parse().ok()?,
        value.to_owned(),
        kind.trim().to_owned(),
    ))
}

/// p6spy 的一行里 `statement` 之后的部分，去掉连接编号和地址。
fn p6spy_statement(line: &str) -> Option<&str> {
    let mut rest = line;
    let mut found = None;
    while let Some((segment, tail)) = rest.split_once('|') {
        let segment = segment.trim();
        // p6spy 3 的 segment 要么是 `statement`，要么带前缀 `took 1ms | statement`。
        if segment.eq_ignore_ascii_case("statement") || segment.ends_with(" statement") {
            found = Some(tail);
            break;
        }
        rest = tail;
    }
    let mut rest = found?.trim();
    while rest.starts_with("connection ") || rest.starts_with("url ") {
        rest = rest.split_once('|').map_or("", |(_, tail)| tail.trim());
    }
    Some(rest)
}

fn split_p6spy_params(rest: &str) -> (String, Option<String>) {
    match rest.rsplit_once("| params:") {
        Some((sql, params)) => (sql.trim().to_owned(), Some(params.trim().to_owned())),
        None => (rest.trim().to_owned(), None),
    }
}

/// `带 ? 的 SQL` + 分隔符 + `填好值的 SQL` 里的后一半。SQL 自己也可能有 `||`，
/// 所以找两边对得上的那个分隔符；都对不上就是只打了一份。
fn filled_sql(text: &str, separator: char) -> &str {
    text.match_indices(separator)
        .map(|(at, _)| (text[..at].trim(), text[at + 1..].trim()))
        .find(|(prepared, filled)| fills(prepared, filled))
        .map_or(text, |(_, filled)| filled)
}

/// `filled` 是不是把 `prepared` 的 `?` 换成了值。
fn fills(prepared: &str, filled: &str) -> bool {
    let positions = placeholder_positions(prepared);
    let (Some(first), Some(last)) = (positions.first(), positions.last()) else {
        return !prepared.is_empty() && prepared == filled;
    };
    let Some(mut rest) = filled
        .strip_prefix(&prepared[..*first])
        .and_then(|rest| rest.strip_suffix(&prepared[*last + 1..]))
    else {
        return false;
    };
    positions.windows(2).all(|pair| {
        let chunk = &prepared[pair[0] + 1..pair[1]];
        match rest.find(chunk) {
            Some(at) => {
                rest = &rest[at + chunk.len()..];
                true
            }
            None => false,
        }
    })
}

fn finish_entry(
    preparing: &str,
    params: Option<&ParamInput>,
    format: &'static str,
) -> Result<ParsedStatement, Error> {
    let (executable_sql, parameters) = match params {
        Some(params) => {
            let display = match params {
                ParamInput::MyBatis(text)
                | ParamInput::Literals(text)
                | ParamInput::Druid(text, _) => text.trim().to_owned(),
                ParamInput::Typed(pairs) => pairs
                    .iter()
                    .map(|(value, kind)| format!("{value}({kind})"))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            (render(preparing, params)?, display)
        }
        None if has_placeholder(preparing) => {
            return Err(Error::Invalid(tr!(
                "SQL 含占位符但缺少参数日志（{} 个占位符）",
                "The SQL has placeholders but the log has no parameters ({} placeholders)",
                placeholder_positions(preparing).len()
            )));
        }
        None => (preparing.to_owned(), String::new()),
    };
    Ok(ParsedStatement {
        preparing: preparing.to_owned(),
        parameters,
        executable_sql,
        format,
    })
}

fn render(sql: &str, params: &ParamInput) -> Result<String, Error> {
    let positions = placeholder_positions(sql);
    let mismatch = |count: usize| {
        Error::Invalid(tr!(
            "参数数量不匹配：SQL 有 {} 个占位符，日志有 {count} 个参数",
            "The SQL has {} placeholders but the log has {count} parameters",
            positions.len()
        ))
    };
    let typed = |values: Vec<(String, Option<String>)>| {
        values
            .into_iter()
            .enumerate()
            .map(|(index, (raw, kind))| match kind {
                None => Ok("NULL".to_owned()),
                Some(kind) => format_typed(&raw, &kind).map_err(|error| {
                    let error = match error {
                        Error::Invalid(message) => message,
                        other => other.to_string(),
                    };
                    Error::Invalid(tr!(
                        "第 {} 个参数{error}",
                        "Parameter {}: {error}",
                        index + 1
                    ))
                }),
            })
            .collect::<Result<Vec<_>, _>>()
    };
    let values = match params {
        ParamInput::MyBatis(text) => match split_params(text, positions.len()) {
            Some(values) => typed(values)?,
            None => {
                return Err(match split_as(text.trim_end(), false, true, false) {
                    Some(values) => mismatch(values.len()),
                    None => Error::Invalid(tr!(
                        "无法解析参数类型：{}",
                        "The parameter type could not be read: {}",
                        abbreviate(text, 80)
                    )),
                });
            }
        },
        // Hibernate 把 null 直接打成 `[null]`。
        ParamInput::Typed(pairs) => typed(
            pairs
                .iter()
                .map(|(raw, kind)| (raw.clone(), (raw != "null").then(|| kind.clone())))
                .collect(),
        )?,
        ParamInput::Literals(text) => split_literals(text)?
            .into_iter()
            .map(validate_literal)
            .collect::<Result<Vec<_>, _>>()?,
        ParamInput::Druid(values, types) => {
            let inner = |text: &str| {
                let text = text.strip_prefix('[').unwrap_or(text);
                text.strip_suffix(']').unwrap_or(text).to_owned()
            };
            let (values, types) = (inner(values), inner(types));
            let kinds: Vec<_> = types.split(", ").filter(|t| !t.is_empty()).collect();
            // 只有一个参数时整段都是它的值，逗号也算。
            let values: Vec<_> = match kinds.len() {
                0 => Vec::new(),
                1 => vec![values.as_str()],
                _ => values.split(", ").collect(),
            };
            if values.len() != kinds.len() {
                return Err(Error::Invalid(tr!(
                    "参数值里有逗号，Druid 日志没有标出边界，分不开",
                    "A parameter contains a comma and the Druid log does not mark where values end"
                )));
            }
            typed(
                values
                    .into_iter()
                    .zip(kinds)
                    .map(|(raw, kind)| {
                        let null = raw.eq_ignore_ascii_case("null");
                        (raw.to_owned(), (!null).then(|| kind.to_owned()))
                    })
                    .collect(),
            )?
        }
    };
    if values.len() != positions.len() {
        return Err(mismatch(values.len()));
    }
    let mut out = String::new();
    let mut last = 0;
    for (position, value) in positions.iter().zip(values.iter()) {
        out.push_str(&sql[last..*position]);
        out.push_str(value);
        last = *position + 1;
    }
    out.push_str(&sql[last..]);
    Ok(out)
}

/// p6spy / Druid 的字面量列表：`[1, 'x', null]` 或 `1, 'x', null`。
fn split_literals(text: &str) -> Result<Vec<String>, Error> {
    let text = text.trim();
    let text = text
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(text)
        .trim();
    if text.is_empty() || text.eq_ignore_ascii_case("null") && text.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(expected) => {
                current.push(ch);
                if ch == expected {
                    if chars.peek() == Some(&expected) {
                        current.push(chars.next().unwrap());
                    } else {
                        quote = None;
                    }
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                ',' => {
                    out.push(current.trim().to_owned());
                    current.clear();
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_owned());
    }
    Ok(out)
}

/// 校验并规范化 SQL 字面量，拒绝无法确定的表达式避免拼出错误 SQL。
fn validate_literal(value: String) -> Result<String, Error> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return Ok("NULL".into());
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        return Ok(trimmed.to_ascii_uppercase());
    }
    if trimmed
        .chars()
        .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'))
        && trimmed.chars().any(|ch| ch.is_ascii_digit())
    {
        return Ok(trimmed.to_owned());
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return Ok(trimmed.to_owned());
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = trimmed[1..trimmed.len() - 1].replace('\'', "''");
        return Ok(format!("'{inner}'"));
    }
    Err(Error::Invalid(tr!(
        "无法识别的参数值：{trimmed}",
        "Unknown parameter value: {trimmed}"
    )))
}

fn has_placeholder(sql: &str) -> bool {
    !placeholder_positions(sql).is_empty()
}

/// JDBC 占位符只认字符串、标识符和注释之外的问号。
fn placeholder_positions(sql: &str) -> Vec<usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        Single,
        Double,
        Backtick,
        LineComment,
        BlockComment,
    }

    let mut positions = Vec::new();
    let mut state = State::Normal;
    let mut chars = sql.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match state {
            State::Normal => match ch {
                '\'' => state = State::Single,
                '"' => state = State::Double,
                '`' => state = State::Backtick,
                '-' if chars.peek().is_some_and(|(_, next)| *next == '-') => {
                    chars.next();
                    state = State::LineComment;
                }
                '/' if chars.peek().is_some_and(|(_, next)| *next == '*') => {
                    chars.next();
                    state = State::BlockComment;
                }
                '?' => positions.push(index),
                _ => {}
            },
            State::Single => {
                if ch == '\'' {
                    if chars.peek().is_some_and(|(_, next)| *next == '\'') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Double => {
                if ch == '"' {
                    if chars.peek().is_some_and(|(_, next)| *next == '"') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::Backtick => {
                if ch == '`' {
                    if chars.peek().is_some_and(|(_, next)| *next == '`') {
                        chars.next();
                    } else {
                        state = State::Normal;
                    }
                }
            }
            State::LineComment => {
                if ch == '\n' {
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                if ch == '*' && chars.peek().is_some_and(|(_, next)| *next == '/') {
                    chars.next();
                    state = State::Normal;
                }
            }
        }
    }
    positions
}

/// 拆分 MyBatis 的 `值(类型), 值(类型)`，得到（原始值, 类型）；没有类型的是 null。
///
/// 值里也可能有 `), ` 或 `null, ` 这样的内容，所以拿占位符个数当答案：先按最严格的写法拆，
/// 个数对不上再放宽；哪种都对不上就返回 `None`。
fn split_params(values: &str, expected: usize) -> Option<Vec<(String, Option<String>)>> {
    let values = values.trim_end();
    [true, false].into_iter().find_map(|spaced| {
        [(true, false), (true, true), (false, true)]
            .into_iter()
            .filter_map(|(nulls, jdbc)| split_as(values, spaced, nulls, jdbc))
            .find(|params| params.len() == expected)
    })
}

/// `spaced`：参数之间必须是逗号加空格；`nulls`：单独的 `null` 算一个参数；
/// `jdbc`：只认 JDBC 参数会有的类型名，`张三(Manager), ` 这样的内容就不会被切开。
fn split_as(
    values: &str,
    spaced: bool,
    nulls: bool,
    jdbc: bool,
) -> Option<Vec<(String, Option<String>)>> {
    let separator = if spaced { ", " } else { "," };
    let ends = |rest: &str| rest.is_empty() || rest.starts_with(separator);
    let mut out = Vec::new();
    let mut rest = values;
    while !rest.is_empty() {
        let after = if nulls && rest.strip_prefix("null").is_some_and(ends) {
            out.push((String::new(), None));
            4
        } else {
            let (open, close) = rest.match_indices(')').find_map(|(close, _)| {
                let open = rest[..close].rfind('(')?;
                let kind = &rest[open + 1..close];
                let known = is_type_name(kind) && (!jdbc || is_jdbc_type(kind));
                (known && ends(&rest[close + 1..])).then_some((open, close))
            })?;
            out.push((
                rest[..open].to_owned(),
                Some(rest[open + 1..close].to_owned()),
            ));
            close + 1
        };
        // 只去掉分隔符自己的空格：值开头的空格和逗号是内容。
        rest = &rest[after..];
        rest = rest.strip_prefix(',').unwrap_or(rest);
        rest = rest.strip_prefix(' ').unwrap_or(rest);
    }
    Some(out)
}

fn is_type_name(kind: &str) -> bool {
    kind.ends_with("[]")
        || (kind
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.'))
            && kind
                .rsplit('.')
                .next()
                .is_some_and(|name| name.starts_with(char::is_uppercase)))
}

fn is_jdbc_type(kind: &str) -> bool {
    matches!(
        kind,
        "String"
            | "Character"
            | "Integer"
            | "Long"
            | "Short"
            | "Byte"
            | "Boolean"
            | "Double"
            | "Float"
            | "BigDecimal"
            | "BigInteger"
            | "Date"
            | "Time"
            | "Timestamp"
            | "LocalDate"
            | "LocalTime"
            | "LocalDateTime"
            | "OffsetDateTime"
            | "ZonedDateTime"
            | "Instant"
            | "UUID"
            | "PGobject"
    ) || ["[]", "Stream", "Reader"]
        .iter()
        .any(|suffix| kind.ends_with(suffix))
}

/// 按参数类型生成 SQL 字面量；不支持的类型直接报错而不是静默拼错。
pub fn format_typed(raw: &str, kind: &str) -> Result<String, Error> {
    let kind = kind.trim();
    let simple = kind.rsplit('.').next().unwrap_or(kind);
    // 流、数组打印出来的是对象地址或 Java 写法，不是能执行的值。
    if [
        "[]", "lob", "LOB", "BINARY", "Stream", "Reader", "Array", "ARRAY",
    ]
    .iter()
    .any(|suffix| simple.ends_with(suffix))
    {
        return Err(Error::Invalid(tr!(
            "（{kind}）是二进制、大文本或数组，日志里没有它的内容，无法还原",
            "{kind} is binary, large text or an array. The log does not hold its content"
        )));
    }
    if simple.eq_ignore_ascii_case("boolean") || (simple == "BIT" && raw.parse::<bool>().is_ok()) {
        return match raw.trim() {
            "true" | "false" => Ok(raw.trim().to_ascii_uppercase()),
            _ => Err(Error::Invalid(tr!(
                "无效布尔参数：{raw}",
                "Not a boolean: {raw}"
            ))),
        };
    }
    if matches!(
        simple,
        "Integer"
            | "int"
            | "Long"
            | "long"
            | "Short"
            | "short"
            | "Byte"
            | "byte"
            | "Double"
            | "double"
            | "Float"
            | "float"
            | "BigDecimal"
            | "BigInteger"
            | "Number"
            | "BIGINT"
            | "INTEGER"
            | "INT"
            | "SMALLINT"
            | "TINYINT"
            | "DECIMAL"
            | "NUMERIC"
            | "DOUBLE"
            | "FLOAT"
            | "REAL"
    ) {
        let raw = raw.trim();
        let numeric = raw
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'));
        if !numeric || !raw.chars().any(|ch| ch.is_ascii_digit()) {
            return Err(Error::Invalid(tr!(
                "无效数值参数：{raw}",
                "Not a number: {raw}"
            )));
        }
        return Ok(raw.to_owned());
    }
    let value = if matches!(simple, "LocalDateTime" | "OffsetDateTime" | "ZonedDateTime")
        && raw.len() >= 16
        && raw.as_bytes().get(10) == Some(&b'T')
    {
        // MyBatis 常把 LocalDateTime 打成 ISO 格式，SQL 里用空格分隔日期与时间。
        raw.replacen('T', " ", 1)
    } else {
        raw.to_owned()
    };
    Ok(format!("'{}'", value.replace('\'', "''")))
}

/// 忽略表按 FROM/JOIN/UPDATE/INTO 后的主表名匹配，避免只在整条 SQL 里做模糊包含。
pub fn references_ignored_table(sql: &str, ignored: &[String]) -> bool {
    if ignored.is_empty() {
        return false;
    }
    let ignored: Vec<String> = ignored
        .iter()
        .map(|name| {
            name.trim()
                .trim_matches('"')
                .trim_matches('`')
                .to_ascii_lowercase()
        })
        .filter(|name| !name.is_empty())
        .collect();
    let mut state = ScanState::Normal;
    let mut want_table = false;
    let mut word = String::new();
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        match state {
            ScanState::Normal => {
                if ch == '\'' {
                    state = ScanState::Single;
                } else if ch == '"' {
                    state = ScanState::Double;
                } else if ch == '`' {
                    state = ScanState::Backtick;
                } else if ch == '-' && chars.peek() == Some(&'-') {
                    chars.next();
                    state = ScanState::LineComment;
                } else if ch == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    state = ScanState::BlockComment;
                } else if ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.') {
                    word.push(ch);
                } else if !word.is_empty() {
                    if take_table_token(&word, &mut want_table, &ignored) {
                        return true;
                    }
                    word.clear();
                }
            }
            ScanState::Single => {
                if ch == '\'' {
                    state = ScanState::Normal;
                }
            }
            // 引号里是表名的一部分：`db`.`sys_log` 和 db.sys_log 是一回事。
            ScanState::Double => {
                if ch == '"' {
                    state = ScanState::Normal;
                } else {
                    word.push(ch);
                }
            }
            ScanState::Backtick => {
                if ch == '`' {
                    state = ScanState::Normal;
                } else {
                    word.push(ch);
                }
            }
            ScanState::LineComment => {
                if ch == '\n' {
                    state = ScanState::Normal;
                }
            }
            ScanState::BlockComment => {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    state = ScanState::Normal;
                }
            }
        }
    }
    !word.is_empty() && take_table_token(&word, &mut want_table, &ignored)
}

#[derive(Clone, Copy)]
enum ScanState {
    Normal,
    Single,
    Double,
    Backtick,
    LineComment,
    BlockComment,
}

fn take_table_token(word: &str, want_table: &mut bool, ignored: &[String]) -> bool {
    let token = word.trim_matches('.').to_ascii_lowercase();
    if matches!(token.as_str(), "from" | "join" | "update" | "into") {
        *want_table = true;
        return false;
    }
    if !*want_table {
        return false;
    }
    *want_table = false;
    let table = token.rsplit('.').next().unwrap_or(&token);
    ignored.iter().any(|name| name == &token || name == table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_mybatis_batch_and_isolates_bad_entry() {
        let log = concat!(
            "==>  Preparing: SELECT * FROM t_user WHERE name = ? AND age > ?\n",
            "==> Parameters: alice(String), 18(Integer)\n",
            "==>  Preparing: UPDATE t_user SET name = ? WHERE id = ?\n",
            "==> Parameters: only_one(String)\n",
            "==>  Preparing: SELECT COUNT(*) FROM t_user\n",
        );
        let outcome = parse_entries_detailed(log).unwrap();
        assert_eq!(outcome.entries.len(), 2);
        assert_eq!(outcome.errors.len(), 1);
        assert!(outcome.errors[0].contains("第 2 条"));
        assert_eq!(
            outcome.entries[0].executable_sql,
            "SELECT * FROM t_user WHERE name = 'alice' AND age > 18"
        );
        assert_eq!(
            outcome.entries[1].executable_sql,
            "SELECT COUNT(*) FROM t_user"
        );
        assert_eq!(outcome.entries[0].format, "mybatis");
    }

    #[test]
    fn quotes_local_datetime_and_null_by_type() {
        assert_eq!(
            format_typed("2026-09-29T09:51:43", "LocalDateTime").unwrap(),
            "'2026-09-29 09:51:43'"
        );
        // 真正的 null 没有类型，带类型的是内容为 null 的字符串。
        assert_eq!(format_typed("null", "String").unwrap(), "'null'");
        assert!(format_typed("abc", "Long").is_err());
    }

    #[test]
    fn restores_hibernate_binding_parameters() {
        let log = concat!(
            "Hibernate: select * from t_order where id = ? and status = ?\n",
            "binding parameter [1] as [BIGINT] - [42]\n",
            "binding parameter [2] as [VARCHAR] - [PAID]\n",
        );
        let entries = parse_entries(log).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "select * from t_order where id = 42 and status = 'PAID'"
        );
        assert_eq!(entries[0].format, "hibernate");
    }

    #[test]
    fn restores_p6spy_and_druid_formats() {
        let p6 = "#123 | took 1ms | statement | connection 0| url jdbc:mysql://localhost/db | SELECT * FROM t WHERE id = ? AND role = ? | params: 1, 'adm'\n";
        let entries = parse_entries(p6).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "SELECT * FROM t WHERE id = 1 AND role = 'adm'"
        );
        assert_eq!(entries[0].format, "p6spy");

        let druid = concat!(
            "{conn-1, pstmt-1} executed sql : SELECT * FROM t WHERE name = ?\n",
            "{conn-1, pstmt-1} parameters : ['bob']\n",
        );
        let entries = parse_entries(druid).unwrap();
        assert_eq!(
            entries[0].executable_sql,
            "SELECT * FROM t WHERE name = 'bob'"
        );
        assert_eq!(entries[0].format, "druid");
    }
}
