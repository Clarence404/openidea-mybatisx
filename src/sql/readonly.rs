//! 只读检查：渲染出来的 SQL 必须是一条不会改数据的查询。
use crate::sql::dialect::SqlDialect;
use crate::sql::params::{declares_bind, node_inner_bounds, strip_xml_comments};
use crate::syntax::xml::{MapperXml, XmlNode, param_refs};
use openidea_plugin::Error;
use std::collections::BTreeSet;

/// 校验语句标签为 `<select>` 且自身及 `<include>` 片段不包含 `${}` 文本直拼占位符。
pub fn ensure_safe_statement(
    source: &str,
    mapper: &MapperXml,
    statement: &XmlNode,
) -> Result<(), Error> {
    if !statement.tag.eq_ignore_ascii_case("select") {
        return Err(Error::Invalid(tr!(
            "当前语句不支持运行，仅支持执行 SELECT 查询语句",
            "Only SELECT statements can be run"
        )));
    }
    ensure_no_raw_interpolation(source, mapper, statement, &BTreeSet::new(), 0)
}

/// 递归检查语句与 `<include>` 片段中是否存在 `${}`，阻止任意文本拼接注入。
///
/// `fixed` 是外层 `<include>` 的 `<property>` 给出的名字：值写死在 XML 里，`${alias}` 引用它们没有风险。
pub fn ensure_no_raw_interpolation(
    source: &str,
    mapper: &MapperXml,
    node: &XmlNode,
    fixed: &BTreeSet<String>,
    depth: usize,
) -> Result<(), Error> {
    if depth > 16 {
        return Err(Error::Invalid(tr!(
            "include 嵌套超过 16 层",
            "More than 16 nested includes"
        )));
    }
    let refused = || {
        Error::Invalid(tr!(
            "安全限制：不支持运行包含 ${{}} 文本拼接占位符的语句，请改用 #{{}} 参数占位符",
            "For safety, statements with ${{}} are not run. Use #{{}} instead"
        ))
    };
    if node.tag == "include" {
        let mut inner = fixed.clone();
        for child in &node.children {
            if child.tag != "property" {
                continue;
            }
            let value = child.attr_value("value").unwrap_or("");
            if contains_raw_interpolation(value, fixed) {
                return Err(refused());
            }
            // `<bind>` 有同名变量时分不清引用的是哪个，不当成写死的。
            if let Some(name) = child.attr_value("name")
                && !(mapper.statements.iter())
                    .chain(&mapper.fragments)
                    .any(|node| declares_bind(node, name))
            {
                inner.insert(name.to_owned());
            }
        }
        if let Some(refid) = node.attr_value("refid")
            && let Some(fragment) = mapper
                .fragments
                .iter()
                .find(|fragment| fragment.attr_value("id") == Some(refid))
        {
            ensure_no_raw_interpolation(source, mapper, fragment, &inner, depth + 1)?;
        }
        return Ok(());
    }
    if node.self_closing {
        return Ok(());
    }
    let Some((open_end, close_start)) = node_inner_bounds(source, node) else {
        return Ok(());
    };
    // `<foreach item>` 的同名变量会盖住写死的值，里面是用户填的参数。
    let mut inner = fixed.clone();
    if node.tag == "foreach" {
        for (attr, default) in [("item", "item"), ("index", "index")] {
            inner.remove(node.attr_value(attr).unwrap_or(default));
        }
    }
    let mut cursor = open_end;
    for child in &node.children {
        if child.start < cursor || child.end > close_start {
            continue;
        }
        if contains_raw_interpolation(&strip_xml_comments(&source[cursor..child.start]), &inner) {
            return Err(refused());
        }
        ensure_no_raw_interpolation(source, mapper, child, &inner, depth)?;
        cursor = child.end;
    }
    if contains_raw_interpolation(&strip_xml_comments(&source[cursor..close_start]), &inner) {
        return Err(refused());
    }
    Ok(())
}

/// 文本里有没有 `${}`，引用 `fixed` 里的名字不算。
pub fn contains_raw_interpolation(text: &str, fixed: &BTreeSet<String>) -> bool {
    let known = param_refs(text)
        .iter()
        .filter(|reference| reference.kind == '$' && fixed.contains(&reference.expr))
        .count();
    text.matches("${").count() > known
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlToken {
    Word(String),
    /// 带引号的标识符，不含外层引号。
    QuotedIdent(String),
    StringLiteral,
    /// 没有闭合的引号，后面全在引号里。
    Unclosed,
    Semicolon,
    LParen,
    RParen,
    Dot,
    Other,
}

/// 严格校验渲染后的最终 SQL 为单条只读查询语句，阻止写操作、多语句及行锁子句。
pub fn ensure_readonly_query(sql: &str, dialect: SqlDialect) -> Result<(), Error> {
    if sql.contains('\0') {
        return Err(Error::Invalid(tr!(
            "SQL 不能包含 NUL 字符",
            "The SQL cannot contain NUL"
        )));
    }
    let mut closed = false;
    for reading in readings(dialect) {
        let tokens = tokenize_sql(sql, *reading)?;
        // 按这种断法引号没闭合：服务器真这样断词就会报语法错误，前面那段又查过是单条查询，没有别的会执行。
        // 只要还有一种断法是完整的就放行，`LIKE '%\_%' ESCAPE '\'` 才能用。
        closed |= tokens.last() != Some(&SqlToken::Unclosed);
        validate_readonly_tokens(&tokens, reading.dialect)?;
    }
    if closed {
        Ok(())
    } else {
        Err(Error::Invalid(tr!(
            "SQL 里的字符串或引号标识符没有闭合",
            "A SQL string or quoted identifier is not closed"
        )))
    }
}

/// 一种断词方式。
#[derive(Clone, Copy)]
pub struct Reading {
    dialect: SqlDialect,
    /// `'…'` 里的反斜杠是转义符。
    single: bool,
    /// `"…"` 里的反斜杠是转义符。
    double: bool,
}

pub const fn reading(dialect: SqlDialect, single: bool, double: bool) -> Reading {
    Reading {
        dialect,
        single,
        double,
    }
}

/// 服务器可能采用的断词方式，每一种都安全才放行。
///
/// MySQL 的反斜杠和双引号受 `sql_mode`（`NO_BACKSLASH_ESCAPES`、`ANSI_QUOTES`）影响，PostgreSQL 的反斜杠受
/// `standard_conforming_strings` 影响；通用 JDBC 不知道背后是哪种库，几种都要检查。
pub fn readings(dialect: SqlDialect) -> &'static [Reading] {
    const MYSQL: [Reading; 3] = [
        reading(SqlDialect::MySql, true, true),
        reading(SqlDialect::MySql, true, false),
        reading(SqlDialect::MySql, false, false),
    ];
    const POSTGRES: [Reading; 2] = [
        reading(SqlDialect::Postgres, true, false),
        reading(SqlDialect::Postgres, false, false),
    ];
    match dialect {
        SqlDialect::MySql => &MYSQL,
        SqlDialect::Postgres => &POSTGRES,
        SqlDialect::ClickHouse => &const { [reading(SqlDialect::ClickHouse, true, true)] },
        SqlDialect::SqlServer => &const { [reading(SqlDialect::SqlServer, false, false)] },
        SqlDialect::Oracle => &const { [reading(SqlDialect::Oracle, false, false)] },
        SqlDialect::Sqlite => &const { [reading(SqlDialect::Sqlite, false, false)] },
        SqlDialect::Standard => {
            &const {
                [
                    reading(SqlDialect::Standard, false, false),
                    reading(SqlDialect::SqlServer, false, false),
                    reading(SqlDialect::Oracle, false, false),
                    reading(SqlDialect::ClickHouse, true, true),
                    MYSQL[0],
                    MYSQL[1],
                    MYSQL[2],
                    POSTGRES[0],
                    POSTGRES[1],
                ]
            }
        }
    }
}

/// 名字像查询、实际会改数据、改会话或断开别人连接的函数。用户自己写的函数认不出来。
pub fn function_has_side_effects(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "SETVAL",
        "NEXTVAL",
        "SET_CONFIG",
        "PG_NOTIFY",
        "PG_RELOAD_CONF",
        "PG_ROTATE_LOGFILE",
        "PG_SWITCH_WAL",
        "PG_SWITCH_XLOG",
        "PG_PROMOTE",
        "PG_START_BACKUP",
        "PG_STOP_BACKUP",
        "PG_STAT_STATEMENTS_RESET",
        "LO_CREAT",
        "LO_CREATE",
        "LO_FROM_BYTEA",
        "LO_IMPORT",
        "LO_EXPORT",
        "LO_PUT",
        "LO_TRUNCATE",
        "LO_UNLINK",
        "LOWRITE",
        "GET_LOCK",
        "RELEASE_LOCK",
        "RELEASE_ALL_LOCKS",
        "OPENQUERY",
        "OPENROWSET",
        "OPENDATASOURCE",
        "LOAD_EXTENSION",
        "SYS_EXEC",
        "SYS_EVAL",
    ];
    const PREFIXES: &[&str] = &[
        "DBLINK",
        "PG_TERMINATE_",
        "PG_CANCEL_",
        "PG_ADVISORY_",
        "PG_BACKUP_",
        "PG_TRY_ADVISORY_",
        "PG_CREATE_",
        "PG_DROP_",
        "PG_COPY_",
        "PG_FILE_",
        "PG_LOGICAL_",
        "PG_REPLICATION_",
        "PG_STAT_RESET",
        "PG_WAL_REPLAY_",
        // 参数是另一条 SQL，里面还能再调用上面这些。
        "QUERY_TO_XML",
    ];
    let name = name.to_ascii_uppercase();
    // `U&"set\0076al"` 这种转义写法不展开，直接按有副作用处理。
    name.contains('\\')
        || NAMES.contains(&name.as_str())
        || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// SQL Server 的语句之间可以不写分号，`SELECT 1 SHUTDOWN` 是两条。这些都是保留字，不会是没加方括号的列名。
pub const SQL_SERVER_STATEMENTS: &[&str] = &[
    "ADD",
    "BACKUP",
    "BEGIN",
    "BULK",
    "CHECKPOINT",
    "DBCC",
    "DECLARE",
    "DENY",
    "DUMP",
    "KILL",
    "RECONFIGURE",
    "RESTORE",
    "REVERT",
    "SAVE",
    "SETUSER",
    "SHUTDOWN",
    "TRIGGER",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WRITETEXT",
];

pub fn validate_readonly_tokens(tokens: &[SqlToken], dialect: SqlDialect) -> Result<(), Error> {
    let mut tokens = tokens.to_vec();
    if matches!(tokens.last(), Some(SqlToken::Semicolon)) {
        tokens.pop();
    }
    if tokens.is_empty() {
        return Err(Error::Invalid(tr!("SQL 语句为空", "The SQL is empty")));
    }
    if tokens.contains(&SqlToken::Semicolon) {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行单条只读查询，不支持多语句 SQL",
            "For safety, only one read-only query can be run at a time"
        )));
    }
    let first_non_paren = tokens
        .iter()
        .find(|token| !matches!(token, SqlToken::LParen));
    let Some(SqlToken::Word(leading)) = first_non_paren else {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行 SELECT / WITH 只读查询语句",
            "For safety, only read-only SELECT / WITH queries can be run"
        )));
    };
    if !matches!(leading.as_str(), "SELECT" | "WITH") {
        return Err(Error::Invalid(tr!(
            "安全限制：仅允许执行 SELECT / WITH 只读查询，已拒绝 {leading} 语句",
            "For safety, only read-only SELECT / WITH queries can be run. {leading} was refused"
        )));
    }
    if leading == "WITH"
        && !tokens
            .iter()
            .any(|token| matches!(token, SqlToken::Word(w) if w == "SELECT"))
    {
        return Err(Error::Invalid(tr!(
            "安全限制：WITH 查询必须包含只读 SELECT 语句",
            "For safety, a WITH query must contain a read-only SELECT"
        )));
    }
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1);
        if let SqlToken::Word(name) | SqlToken::QuotedIdent(name) = token
            && matches!(next, Some(SqlToken::LParen))
            && function_has_side_effects(name)
        {
            return Err(Error::Invalid(tr!(
                "安全限制：函数 {name} 会改动数据或影响其他连接，请在查询控制台里执行",
                "For safety, {name} is not run here: it changes data or affects other connections. Use the Query Console"
            )));
        }
        let SqlToken::Word(word) = token else {
            continue;
        };
        let prev = index.checked_sub(1).and_then(|i| tokens.get(i));
        // Oracle 取序列的下一个值写成 `seq.NEXTVAL`，别的库写成 `NEXT VALUE FOR seq`。
        if (dialect == SqlDialect::Oracle
            && word == "NEXTVAL"
            && matches!(prev, Some(SqlToken::Dot)))
            || (word == "NEXT"
                && matches!(next, Some(SqlToken::Word(w)) if w == "VALUE")
                && matches!(tokens.get(index + 2), Some(SqlToken::Word(w)) if w == "FOR"))
        {
            return Err(Error::Invalid(tr!(
                "安全限制：取序列的下一个值会改动序列，请在查询控制台里执行",
                "For safety, taking the next value of a sequence is not run here: it changes the sequence. Use the Query Console"
            )));
        }
        // `t.delete` 是列名。`1. DELETE` 不是：小数点属于数字。
        if matches!(prev, Some(SqlToken::Dot))
            && matches!(
                index.checked_sub(2).and_then(|i| tokens.get(i)),
                Some(SqlToken::Word(_) | SqlToken::QuotedIdent(_) | SqlToken::RParen)
            )
        {
            continue;
        }
        if dialect == SqlDialect::SqlServer
            && SQL_SERVER_STATEMENTS.contains(&word.as_str())
            // MySQL 的 `USE INDEX (…)`；`index` 是保留字，不会是要切换过去的库名。
            && !(word == "USE"
                && matches!(next, Some(SqlToken::Word(w)) if matches!(w.as_str(), "INDEX" | "KEY")))
        {
            return Err(Error::Invalid(tr!(
                "安全限制：只读查询中禁止使用 {word} 关键字",
                "For safety, {word} is not allowed in a read-only query"
            )));
        }
        match word.as_str() {
            // `INSERT(str, 1, 2, 'x')` 是 MySQL 的字符串函数；插入语句后面要先写表名。
            "INSERT" if matches!(next, Some(SqlToken::LParen)) => {}
            // 这些只能写在语句开头。除了 SQL Server，前面都得有分号，走到这里说明它是列名或别名。
            "RENAME" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "CALL" | "EXEC" | "EXECUTE"
            | "COPY" | "LOAD" | "IMPORT" | "PRAGMA" | "VACUUM" | "ATTACH" | "DETACH" | "UNLOCK"
                if dialect != SqlDialect::SqlServer => {}
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "UPSERT" | "CREATE" | "ALTER" | "DROP"
            | "RENAME" | "GRANT" | "REVOKE" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "CALL"
            | "EXEC" | "EXECUTE" | "COPY" | "LOAD" | "IMPORT" | "PRAGMA" | "VACUUM" | "ATTACH"
            | "DETACH" | "INTO" | "OUTFILE" | "DUMPFILE" | "LOCK" | "UNLOCK" => {
                return Err(Error::Invalid(tr!(
                    "安全限制：只读查询中禁止使用 {word} 关键字",
                    "For safety, {word} is not allowed in a read-only query"
                )));
            }
            "SET" => {
                // 允许 CAST(... AS CHAR CHARACTER SET utf8mb4) 中的字符集声明。
                if !matches!(prev, Some(SqlToken::Word(prev_word)) if prev_word == "CHARACTER") {
                    return Err(Error::Invalid(tr!(
                        "安全限制：只读查询中禁止使用 SET 关键字",
                        "For safety, SET is not allowed in a read-only query"
                    )));
                }
            }
            "REPLACE" | "TRUNCATE" => {
                // 允许标量函数调用 REPLACE(...) / TRUNCATE(...)，拦截写操作语句。
                if !matches!(next, Some(SqlToken::LParen)) {
                    return Err(Error::Invalid(tr!(
                        "安全限制：只读查询中禁止使用 {word} 语句",
                        "For safety, {word} statements are not allowed in a read-only query"
                    )));
                }
            }
            "UPDLOCK" | "XLOCK" | "TABLOCKX" if dialect == SqlDialect::SqlServer => {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持执行带 {word} 锁提示的查询",
                    "For safety, queries with the lock hint {word} are not run"
                )));
            }
            "FOR" => {
                let next2 = tokens.get(index + 2);
                let next3 = tokens.get(index + 3);
                let is_row_lock = matches!(
                    next,
                    Some(SqlToken::Word(w)) if matches!(w.as_str(), "UPDATE" | "SHARE")
                ) || (matches!(next, Some(SqlToken::Word(w)) if w == "KEY")
                    && matches!(next2, Some(SqlToken::Word(w)) if w == "SHARE"))
                    || (matches!(next, Some(SqlToken::Word(w)) if w == "NO")
                        && matches!(next2, Some(SqlToken::Word(w)) if w == "KEY")
                        && matches!(next3, Some(SqlToken::Word(w)) if w == "UPDATE"));
                if is_row_lock {
                    return Err(Error::Invalid(tr!(
                        "安全限制：不支持执行带行锁子句（FOR UPDATE / FOR SHARE）的查询",
                        "For safety, queries that lock rows (FOR UPDATE / FOR SHARE) are not run"
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 扫描 SQL 词法单元；字符串、标识符和注释均按目标方言解析。
pub fn tokenize_sql(sql: &str, reading: Reading) -> Result<Vec<SqlToken>, Error> {
    let Reading {
        dialect,
        single: backslash_escapes,
        double: backslash_in_double,
    } = reading;
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    // PostgreSQL 的 `E'…'` 之后是第几个词法单元。
    let mut after_escape_string = None;
    let mut i = 0;
    while i < bytes.len() {
        let ch = sql[i..].chars().next().unwrap_or(' ');
        if ch.is_ascii_whitespace() || ch == '\u{b}' {
            i += 1;
            continue;
        }
        if is_ambiguous_space(ch) {
            return Err(Error::Invalid(tr!(
                "SQL 里有全角空格、不间断空格或看不见的字符（U+{:04X}），请删掉或改成普通空格",
                "The SQL contains a full-width space, a non-breaking space or an invisible character (U+{:04X}). Remove it or use a normal space",
                u32::from(ch)
            )));
        }
        if sql[i..].starts_with("--") && is_line_comment_start(dialect, bytes.get(i + 2).copied()) {
            i += 2;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if matches!(dialect, SqlDialect::MySql | SqlDialect::ClickHouse) && ch == '#' {
            i += 1;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if dialect == SqlDialect::ClickHouse && sql[i..].starts_with("//") {
            i += 2;
            i = skip_line_comment(sql, i)?;
            continue;
        }
        if sql[i..].starts_with("/*") {
            if dialect == SqlDialect::MySql
                && (sql[i + 2..].starts_with('!')
                    || sql[i + 2..].starts_with("M!")
                    || sql[i + 2..].starts_with("m!"))
            {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持包含可执行条件注释 /*! ... */ 或 /*M! ... */ 的 SQL",
                    "For safety, SQL with executable comments /*! ... */ or /*M! ... */ is not run"
                )));
            }
            let nested = matches!(
                dialect,
                SqlDialect::Postgres | SqlDialect::SqlServer | SqlDialect::ClickHouse
            );
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if nested && sql[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else if sql[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += sql[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            if depth > 0 {
                return Err(Error::Invalid(tr!(
                    "SQL 块注释未闭合",
                    "A SQL block comment is not closed"
                )));
            }
            continue;
        }

        // `U&"set!0076al" UESCAPE '!'` 能把函数名写成认不出来的样子，正常查询用不到。
        if dialect == SqlDialect::Postgres && starts_with_ignore_ascii_case(&sql[i..], "u&\"") {
            return Err(Error::Invalid(tr!(
                "安全限制：不支持 U&\"…\" 写法的标识符",
                "For safety, SQL with U&\"...\" identifiers is not run"
            )));
        }
        // SQLite 的参数可以带括号，里面的引号不算引号：`$a(')`。值都已经代入，不会再有参数。
        if dialect == SqlDialect::Sqlite
            && matches!(ch, '$' | '@' | ':' | '#')
            && sql[i + 1..]
                .trim_start_matches(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | ':') || !c.is_ascii()
                })
                .starts_with('(')
        {
            return Err(Error::Invalid(tr!(
                "安全限制：SQL 里还有没代入值的参数",
                "For safety, SQL that still has a parameter is not run"
            )));
        }
        // 先处理带前缀的字符串，避免 E'...'、U&'...'、q'[...]' 被误拆成标识符和普通引号。
        if let Some(end) = consume_prefixed_string(sql, i, dialect, backslash_escapes)? {
            let Some(end) = end else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            tokens.push(SqlToken::StringLiteral);
            if dialect == SqlDialect::Postgres && matches!(ch, 'e' | 'E') {
                after_escape_string = Some(tokens.len());
            }
            i = end;
            continue;
        }
        // 新版 MySQL 也有美元引号，旧版没有，两种断词结果不同。
        if ch == '$' && dialect == SqlDialect::MySql && dollar_quote_tag_len(&sql[i..]).is_some() {
            return Err(Error::Invalid(tr!(
                "安全限制：不支持包含 $$ 的 SQL",
                "For safety, SQL with $$ is not run"
            )));
        }
        if ch == '$'
            && matches!(dialect, SqlDialect::Postgres | SqlDialect::ClickHouse)
            && let Some(end) = consume_dollar_quote(sql, i, dialect == SqlDialect::Postgres)?
        {
            i = end;
            tokens.push(SqlToken::StringLiteral);
            continue;
        }
        if ch == '\'' {
            // PostgreSQL 里隔着换行的两段字符串是同一个，第二段沿用 `E'…'` 的反斜杠规则，两种断法都不对。
            if after_escape_string == Some(tokens.len()) {
                return Err(Error::Invalid(tr!(
                    "安全限制：不支持分成几段写的 E'…' 字符串，请写成一段",
                    "For safety, an E'...' string written in several parts is not run. Write it as one"
                )));
            }
            let allow_backslash = backslash_escapes
                && matches!(
                    dialect,
                    SqlDialect::MySql | SqlDialect::Postgres | SqlDialect::ClickHouse
                );
            let Some(end) = consume_quoted(sql, i, b'\'', allow_backslash) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::StringLiteral);
            continue;
        }
        if ch == '"' {
            let start = i + 1;
            let Some(end) = consume_quoted(sql, i, b'"', backslash_in_double) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        if ch == '`'
            && matches!(
                dialect,
                SqlDialect::MySql | SqlDialect::Sqlite | SqlDialect::ClickHouse
            )
        {
            let allow_backslash = dialect == SqlDialect::ClickHouse;
            let start = i + 1;
            let Some(end) = consume_quoted(sql, i, b'`', allow_backslash) else {
                tokens.push(SqlToken::Unclosed);
                break;
            };
            i = end;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        if ch == '[' && matches!(dialect, SqlDialect::Sqlite | SqlDialect::SqlServer) {
            let allow_double = dialect == SqlDialect::SqlServer;
            let start = i + 1;
            i = consume_bracket(sql, i, allow_double)?;
            tokens.push(SqlToken::QuotedIdent(sql[start..i - 1].to_owned()));
            continue;
        }
        match ch {
            ';' => {
                tokens.push(SqlToken::Semicolon);
                i += 1;
            }
            '(' => {
                tokens.push(SqlToken::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(SqlToken::RParen);
                i += 1;
            }
            '.' => {
                tokens.push(SqlToken::Dot);
                i += 1;
            }
            _ if ch.is_ascii_digit() => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                // `1.` 是一个完整的数字，后面可以直接接下一条语句。
                if bytes.get(i) == Some(&b'.') {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                // 指数也是数字的一部分，`1e5.` 后面的词不是它的列。
                let exponent = sql[i..].strip_prefix(['e', 'E']).map(|rest| {
                    let digits = rest.strip_prefix(['+', '-']).unwrap_or(rest);
                    (rest.len() - digits.len(), digits)
                });
                if let Some((sign, digits)) = exponent {
                    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
                    if count > 0 {
                        i += 1 + sign + count;
                    }
                }
                tokens.push(SqlToken::Other);
            }
            // 汉字等也能开头或出现在标识符里：`中$$` 是一个名字，不是美元引号。
            _ if ch.is_ascii_alphabetic() || ch == '_' || !ch.is_ascii() => {
                let start = i;
                while let Some(c) = sql[i..].chars().next()
                    && (c.is_ascii_alphanumeric()
                        || matches!(c, '_' | '$')
                        || (!c.is_ascii() && !is_ambiguous_space(c)))
                {
                    i += c.len_utf8();
                }
                tokens.push(SqlToken::Word(sql[start..i].to_ascii_uppercase()));
            }
            _ => {
                tokens.push(SqlToken::Other);
                i += ch.len_utf8();
            }
        }
    }
    Ok(tokens)
}

/// 普通空白以外的空格和零宽字符：有的库当空白，有的当标识符的一部分，断词结果不一样。
pub fn is_ambiguous_space(ch: char) -> bool {
    !ch.is_ascii()
        && (ch.is_whitespace()
            || matches!(ch, '\u{ad}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}'))
}

/// 行注释的结尾。单独的回车在 PostgreSQL 里也结束注释，在 MySQL 里不结束，含义不确定就不执行。
pub fn skip_line_comment(sql: &str, start: usize) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' {
        if bytes[i] == b'\r' && !matches!(bytes.get(i + 1), None | Some(b'\n')) {
            return Err(Error::Invalid(tr!(
                "SQL 注释里有单独的回车符，请改成换行",
                "A SQL comment contains a lone carriage return. Use a line break"
            )));
        }
        i += 1;
    }
    Ok(i)
}

pub fn is_line_comment_start(dialect: SqlDialect, next: Option<u8>) -> bool {
    if dialect != SqlDialect::MySql {
        return true;
    }
    // MySQL 的 -- 注释要求第二个连字符后是空白或控制字符，否则只是两个减号。
    next.is_none_or(|byte| byte <= 0x20 || byte == 0x7f)
}

/// 带前缀的字符串（`E'…'`、`N'…'`、`q'[…]'`）的结尾；外层 `None` 是没有前缀字符串，里层 `None` 是没闭合。
pub fn consume_prefixed_string(
    sql: &str,
    start: usize,
    dialect: SqlDialect,
    backslash_escapes: bool,
) -> Result<Option<Option<usize>>, Error> {
    let rest = &sql[start..];
    let quoted = |prefix: &str, backslash: bool| {
        starts_with_ignore_ascii_case(rest, prefix)
            .then(|| consume_quoted(sql, start + prefix.len() - 1, b'\'', backslash))
    };
    Ok(match dialect {
        SqlDialect::Postgres => quoted("u&'", false)
            .or_else(|| quoted("e'", true))
            .or_else(|| {
                ["n'", "b'", "x'"]
                    .iter()
                    .find_map(|prefix| quoted(prefix, false))
            }),
        SqlDialect::MySql => quoted("n'", backslash_escapes),
        SqlDialect::SqlServer => quoted("n'", false),
        SqlDialect::Oracle => {
            for prefix in ["q'", "nq'"] {
                if starts_with_ignore_ascii_case(rest, prefix) {
                    return consume_oracle_q_quote(sql, start + prefix.len())
                        .map(|end| Some(Some(end)));
                }
            }
            quoted("n'", false)
        }
        _ => None,
    })
}

pub fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// 引号的结尾，没闭合时是 `None`。连写两个引号表示引号本身。
pub fn consume_quoted(sql: &str, start: usize, quote: u8, backslash: bool) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        let byte = bytes[i];
        if backslash && byte == b'\\' {
            i += 1;
        } else if byte == quote {
            if bytes.get(i + 1) != Some(&quote) {
                return Some(i + 1);
            }
            i += 1;
        }
        i += sql.get(i..)?.chars().next()?.len_utf8();
    }
    None
}

pub fn consume_bracket(sql: &str, start: usize, allow_double: bool) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b']' {
            if allow_double && bytes.get(i + 1) == Some(&b']') {
                i += 2;
                continue;
            }
            return Ok(i + 1);
        }
        i += sql[i..].chars().next().map_or(1, char::len_utf8);
    }
    Err(Error::Invalid(tr!(
        "SQL 方括号标识符未闭合",
        "A bracketed SQL identifier is not closed"
    )))
}

pub fn consume_oracle_q_quote(sql: &str, delimiter_start: usize) -> Result<usize, Error> {
    let bytes = sql.as_bytes();
    let Some(&delimiter) = bytes.get(delimiter_start) else {
        return Err(Error::Invalid(tr!(
            "Oracle q-quote 字符串未闭合",
            "An Oracle q-quote string is not closed"
        )));
    };
    if delimiter > 0x7f {
        return Err(Error::Invalid(tr!(
            "Oracle q-quote 仅支持 ASCII 分隔符",
            "An Oracle q-quote delimiter must be ASCII"
        )));
    }
    let closing = match delimiter {
        b'[' => b']',
        b'{' => b'}',
        b'(' => b')',
        b'<' => b'>',
        b'\'' => {
            return Err(Error::Invalid(tr!(
                "Oracle q-quote 分隔符无效",
                "Invalid Oracle q-quote delimiter"
            )));
        }
        _ => delimiter,
    };
    let mut i = delimiter_start + 1;
    while i < bytes.len() {
        if bytes[i] == closing && bytes.get(i + 1) == Some(&b'\'') {
            return Ok(i + 2);
        }
        i += sql[i..].chars().next().map_or(1, char::len_utf8);
    }
    Err(Error::Invalid(tr!(
        "Oracle q-quote 字符串未闭合",
        "An Oracle q-quote string is not closed"
    )))
}

/// 识别 PostgreSQL/ClickHouse 的 dollar-quoted 字符串起始标记（`$$` 或 `$tag$`）。
pub fn dollar_quote_tag_len(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    if bytes.get(1) == Some(&b'$') {
        return Some(2);
    }
    let second = *bytes.get(1)?;
    if !(second.is_ascii_alphabetic() || second == b'_' || second >= 0x80) {
        return None;
    }
    let mut idx = 2;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if byte == b'$' {
            return Some(idx + 1);
        }
        if !(byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80) {
            return None;
        }
        idx += 1;
    }
    None
}

pub fn consume_dollar_quote(
    sql: &str,
    start: usize,
    require_closing: bool,
) -> Result<Option<usize>, Error> {
    let Some(tag_len) = dollar_quote_tag_len(&sql[start..]) else {
        return Ok(None);
    };
    let tag = &sql[start..start + tag_len];
    let content_start = start + tag_len;
    if let Some(relative_end) = sql[content_start..].find(tag) {
        return Ok(Some(content_start + relative_end + tag_len));
    }
    if require_closing {
        return Err(Error::Invalid(tr!(
            "SQL 美元引号字符串未闭合",
            "A dollar-quoted SQL string is not closed"
        )));
    }
    Ok(None)
}

#[cfg(test)]
#[path = "readonly_tests.rs"]
mod tests;
