use crate::sql::dialect::SqlDialect;
use crate::sql::preview::render_with_mapper_for_dialect;
use crate::sql::readonly::{ensure_readonly_query, ensure_safe_statement};
use crate::syntax::xml::parse_mapper;
use serde_json::json;

fn accepted(dialect: SqlDialect, sql: &str) -> bool {
    ensure_readonly_query(sql, dialect).is_ok()
}

#[test]
fn rejects_raw_dollar_interpolation_in_select_and_included_fragments() {
    let direct_xml = "<mapper namespace=\"demo.M\"><select id=\"x\">${sql}</select></mapper>";
    let direct_mapper = parse_mapper(direct_xml).unwrap();
    assert!(
        ensure_safe_statement(
            direct_xml,
            &direct_mapper,
            direct_mapper.statement("x").unwrap()
        )
        .is_err()
    );

    let include_xml = r#"<mapper namespace="demo.M">
            <sql id="orderPart">ORDER BY ${col}</sql>
            <select id="list">SELECT * FROM users <include refid="orderPart"/></select>
        </mapper>"#;
    let include_mapper = parse_mapper(include_xml).unwrap();
    assert!(
        ensure_safe_statement(
            include_xml,
            &include_mapper,
            include_mapper.statement("list").unwrap()
        )
        .is_err()
    );

    let commented_xml = r#"<mapper namespace="demo.M">
            <select id="ok"><!-- ${ignored} -->SELECT * FROM users WHERE id = #{id}</select>
        </mapper>"#;
    let commented_mapper = parse_mapper(commented_xml).unwrap();
    assert!(
        ensure_safe_statement(
            commented_xml,
            &commented_mapper,
            commented_mapper.statement("ok").unwrap()
        )
        .is_ok()
    );
}

#[test]
fn allows_valid_single_readonly_queries() {
    for sql in [
        "SELECT * FROM users WHERE id = 1",
        "SELECT * FROM users WHERE id = 1;",
        "/* comment */ SELECT id, REPLACE(name, 'a', 'b'), TRUNCATE(score, 2) FROM users ORDER BY id DESC",
        "WITH active AS (SELECT id FROM users WHERE status = 'DELETE FROM users; DROP TABLE x') SELECT * FROM active",
        "(SELECT id FROM a) UNION ALL (SELECT id FROM b)",
        "SELECT CAST(name AS CHAR CHARACTER SET utf8mb4) FROM users",
        "SELECT 1 -- comment ; DELETE FROM users",
        "SELECT 1 /* comment ; DELETE FROM users */",
    ] {
        assert!(
            ensure_readonly_query(sql, SqlDialect::Standard).is_ok(),
            "unexpected error for: {sql}"
        );
    }

    for (dialect, sql) in [
        (SqlDialect::MySql, "SELECT 1 # ; DROP TABLE users"),
        (SqlDialect::MySql, "SELECT 1 -- comment ; DROP TABLE users"),
        (
            SqlDialect::Postgres,
            "SELECT u.id, u.delete, \"update\" FROM users u WHERE u.note = $$DELETE FROM users$$",
        ),
        (
            SqlDialect::Postgres,
            "SELECT $tag$; DROP TABLE users --$tag$",
        ),
        (
            SqlDialect::Postgres,
            "SELECT 1 /* /* */ ; DELETE FROM users -- */",
        ),
        (SqlDialect::Postgres, "SELECT 1 --; DROP TABLE users"),
        (
            SqlDialect::SqlServer,
            "SELECT 1 /* /* */ ; DELETE FROM users -- */",
        ),
        (
            SqlDialect::SqlServer,
            "SELECT [a]]; DROP TABLE users --] FROM t",
        ),
        (
            SqlDialect::ClickHouse,
            "SELECT 1 /* /* */ ; DELETE FROM users -- */",
        ),
        (
            SqlDialect::ClickHouse,
            "SELECT $tag$; DROP TABLE users --$tag$",
        ),
        (SqlDialect::ClickHouse, "SELECT 1 // ; DROP TABLE users"),
        (SqlDialect::ClickHouse, "SELECT 1 # ; DROP TABLE users"),
        (
            SqlDialect::Oracle,
            "SELECT q'[; DROP TABLE users --]' FROM dual",
        ),
        (SqlDialect::Sqlite, "SELECT [a;b] FROM t"),
        (SqlDialect::Sqlite, "SELECT 1 --; DROP TABLE users"),
    ] {
        assert!(
            ensure_readonly_query(sql, dialect).is_ok(),
            "unexpected error for {dialect:?}: {sql}"
        );
    }
}

#[test]
fn rejects_write_multistatement_locking_and_bypass_queries() {
    for sql in [
        "DELETE FROM users",
        "UPDATE users SET active = 0",
        "INSERT INTO users (id) VALUES (1)",
        "DROP TABLE users",
        "TRUNCATE TABLE users",
        "REPLACE INTO users (id) VALUES (1)",
        "PRAGMA writable_schema = ON",
        "CALL clean_users()",
        "EXPLAIN ANALYZE DELETE FROM users",
        "SELECT 1; DELETE FROM users",
        "SELECT 1; ;",
        "WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d",
        "WITH x AS (SELECT 1) UPDATE users SET active = 0",
        "SELECT * INTO backup_users FROM users",
        "SELECT * FROM users INTO OUTFILE '/tmp/out.txt'",
        "SELECT * FROM users WHERE id = 1 FOR UPDATE",
        "SELECT * FROM users WHERE id = 1 FOR SHARE",
        "SELECT * FROM users WHERE id = 1 LOCK IN SHARE MODE",
        "SELECT 'abc\\'; DELETE FROM users -- '",
        "SELECT $$; DROP TABLE users --$$",
        "SELECT 1 /* /* */ ; DROP TABLE users -- */",
        "SELECT 'unterminated",
        "/* unterminated SELECT 1",
    ] {
        assert!(
            ensure_readonly_query(sql, SqlDialect::Standard).is_err(),
            "expected Standard rejection for: {sql}"
        );
    }

    for (dialect, sql) in [
        (SqlDialect::MySql, "/*!50000 DELETE FROM users */"),
        (
            SqlDialect::MySql,
            "SELECT 1 /*!50000 ; DELETE FROM users */",
        ),
        (
            SqlDialect::MySql,
            "SELECT 1 /*M!100000 ; DELETE FROM users */",
        ),
        (SqlDialect::MySql, "SELECT 'x\\'' ; DROP TABLE users -- '"),
        (SqlDialect::MySql, "SELECT 1 --; DROP TABLE users"),
        (
            SqlDialect::MySql,
            "SELECT 1 /* /* */ ; DROP TABLE users -- */",
        ),
        (SqlDialect::MySql, "SELECT $tag$; DROP TABLE users; --$tag$"),
        (SqlDialect::MySql, "SELECT [a]]; DROP TABLE users --]"),
        (SqlDialect::Postgres, "SELECT 'a\\' ; DROP TABLE users -- '"),
        (SqlDialect::Postgres, "SELECT 1 # ; DROP TABLE users"),
        (SqlDialect::SqlServer, "SELECT 1 # ; DROP TABLE users"),
        (SqlDialect::SqlServer, "SELECT [a]]] ; DROP TABLE users --"),
        (SqlDialect::Sqlite, "SELECT [a]]; DROP TABLE users --]"),
        (SqlDialect::Sqlite, "SELECT 1 # ; DROP TABLE users"),
        (
            SqlDialect::Sqlite,
            "SELECT 1 /* /* */ ; DROP TABLE users -- */",
        ),
        (SqlDialect::Sqlite, "SELECT $$; DROP TABLE users --$$"),
        (SqlDialect::ClickHouse, "SELECT 1; DROP TABLE users"),
        (SqlDialect::ClickHouse, "SELECT [a]]; DROP TABLE users --]"),
    ] {
        assert!(
            ensure_readonly_query(sql, dialect).is_err(),
            "expected {dialect:?} rejection for: {sql}"
        );
    }
}

#[test]
fn dialect_specific_parameter_escaping_blocks_quote_breakout() {
    let xml = r#"<mapper namespace="demo.M">
            <select id="findByName">SELECT * FROM users WHERE name = #{name}</select>
        </mapper>"#;
    let mapper = parse_mapper(xml).unwrap();
    let statement = mapper.statement("findByName").unwrap();
    let payload = r"x\' ; DROP TABLE users -- ";
    let params = json!({ "name": payload });

    let mysql = render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::MySql)
        .unwrap();
    assert_eq!(
        mysql,
        r"SELECT * FROM users WHERE name = 'x\\'' ; DROP TABLE users -- '"
    );
    assert!(ensure_readonly_query(&mysql, SqlDialect::MySql).is_ok());

    let postgres =
        render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::Postgres)
            .unwrap();
    assert_eq!(
        postgres,
        r"SELECT * FROM users WHERE name = E'x\\'' ; DROP TABLE users -- '"
    );
    assert!(ensure_readonly_query(&postgres, SqlDialect::Postgres).is_ok());

    let sqlite =
        render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::Sqlite)
            .unwrap();
    assert_eq!(
        sqlite,
        r"SELECT * FROM users WHERE name = 'x\'' ; DROP TABLE users -- '"
    );
    assert!(ensure_readonly_query(&sqlite, SqlDialect::Sqlite).is_ok());

    let clickhouse =
        render_with_mapper_for_dialect(xml, &mapper, statement, &params, SqlDialect::ClickHouse)
            .unwrap();
    assert_eq!(
        clickhouse,
        r"SELECT * FROM users WHERE name = 'x\\'' ; DROP TABLE users -- '"
    );
    assert!(ensure_readonly_query(&clickhouse, SqlDialect::ClickHouse).is_ok());

    let sqlserver = render_with_mapper_for_dialect(
        xml,
        &mapper,
        statement,
        &json!({ "name": "x' ; DROP TABLE users -- " }),
        SqlDialect::SqlServer,
    )
    .unwrap();
    assert_eq!(
        sqlserver,
        "SELECT * FROM users WHERE name = N'x'' ; DROP TABLE users -- '"
    );
    assert!(ensure_readonly_query(&sqlserver, SqlDialect::SqlServer).is_ok());
}

#[test]
fn the_guard_refuses_statements_hidden_by_lexing_differences() {
    use SqlDialect::{MySql, Postgres, SqlServer, Sqlite, Standard};
    let hidden = [
        // MySQL 的双引号字符串里，反斜杠也是转义。
        (MySql, r#"SELECT "\"" ; DELETE FROM users -- ""#),
        (MySql, "SELECT $$ ' $$ ; DELETE FROM users -- '"),
        (Postgres, "SELECT 1 -- x\r; DELETE FROM users"),
        (Postgres, "SELECT 1 AS 中$$; DELETE FROM users --$$"),
        (Postgres, "SELECT $中$ ' $中$ ; DELETE FROM users -- '"),
        (Postgres, "SELECT 1 AS \u{3000}$$; DELETE FROM users --$$"),
        // SQL Server 的语句之间可以没有分号。
        (SqlServer, "SELECT 1 SHUTDOWN"),
        (SqlServer, "SELECT 1 KILL 53"),
        (SqlServer, "SELECT 1 BACKUP DATABASE app TO DISK = 'x'"),
        (SqlServer, "SELECT 1 DENY SELECT ON users TO app"),
        (SqlServer, "SELECT 1 DUMP DATABASE app TO DISK = 'x'"),
        (SqlServer, "SELECT 1. DELETE FROM users"),
        (SqlServer, "SELECT 1\u{a0}DELETE FROM users"),
        (
            SqlServer,
            "SELECT * FROM OPENQUERY(other, 'DELETE FROM users')",
        ),
        (SqlServer, "SELECT * FROM users WITH (UPDLOCK) WHERE id = 1"),
        (SqlServer, "SELECT 1e5.DELETE FROM users"),
        (SqlServer, "SELECT 1\u{200b}DELETE\u{200b}FROM users"),
        // 换行隔开的第二段沿用 `E'…'` 的反斜杠规则。
        (
            Postgres,
            "SELECT E'a'\n'b\\'' , 'c\\' ; DELETE FROM users -- '",
        ),
        (
            Postgres,
            "SELECT U&\"set!0076al\" UESCAPE '!' ('users_id_seq', 1)",
        ),
        // SQLite 的参数名后面可以带括号，里面的引号不算引号。
        (Sqlite, "SELECT $a(') ; DELETE FROM users -- '"),
        // 引号没闭合时，前面的部分照样要查。
        (Postgres, "SELECT 1; DELETE FROM users WHERE a = 'x\\'"),
        (Postgres, "DELETE FROM users WHERE a = 'x\\'"),
        (MySql, "SELECT 'unterminated"),
        (MySql, "SELECT \"unterminated"),
        // 不知道是哪种库时，按每一种检查。
        (Standard, "SELECT q'[']' FROM dual FOR UPDATE -- '"),
        (Standard, "SELECT 1 // '\n INTO x -- '"),
        (Standard, r#"SELECT "\"" ; DELETE FROM users -- ""#),
        (Standard, "SELECT 1 AS 中$$; DELETE FROM users --$$"),
        (Standard, "SELECT 1 KILL 53"),
    ];
    let missed: Vec<_> = hidden
        .iter()
        .filter(|(dialect, sql)| accepted(*dialect, sql))
        .collect();
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn the_guard_refuses_functions_that_write() {
    for sql in [
        "SELECT setval('users_id_seq', 1)",
        "SELECT pg_catalog.setval('users_id_seq', 1)",
        "SELECT \"setval\"('users_id_seq', 1)",
        "SELECT nextval('users_id_seq')",
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity",
        "SELECT dblink_exec('dbname=x', 'DROP TABLE users')",
        "SELECT query_to_xml('select setval(''s'', 1)', true, true, '')",
    ] {
        assert!(!accepted(SqlDialect::Postgres, sql), "{sql}");
    }
    for (dialect, sql) in [
        (SqlDialect::Oracle, "SELECT users_seq.NEXTVAL FROM dual"),
        (SqlDialect::SqlServer, "SELECT NEXT VALUE FOR users_seq"),
        (SqlDialect::MySql, "SELECT NEXT VALUE FOR users_seq"),
    ] {
        assert!(!accepted(dialect, sql), "{sql}");
    }
}

#[test]
fn the_guard_accepts_ordinary_queries() {
    use SqlDialect::{MySql, Oracle, Postgres, SqlServer, Sqlite, Standard};
    for (dialect, sql) in [
        (
            MySql,
            "SELECT `delete`, t.update FROM t WHERE a = 'it''s' -- 说明\r\n AND b = 1.5",
        ),
        (
            MySql,
            "SELECT \"中文\" AS 名称, COUNT(*) FROM 用户表 WHERE 姓名 LIKE '%张%'",
        ),
        (MySql, "SELECT CONCAT(\"a\", 'b') FROM t LIMIT 10"),
        (
            Postgres,
            "SELECT 名称, $$it's$$ FROM 用户 WHERE id = 1e5 AND x > .5",
        ),
        (Postgres, "SELECT nextval, setval FROM t"),
        (
            Postgres,
            r"SELECT * FROM t WHERE a LIKE '%x\_%' ESCAPE '\' AND b = 1",
        ),
        (Postgres, r"SELECT * FROM t WHERE dir = 'C:\'"),
        (
            Postgres,
            r"SELECT E'a\'b', 'c' FROM t WHERE x = E'\\' AND y = 'z'",
        ),
        (
            Postgres,
            "SELECT copy, load, call, max(a) import FROM t WHERE price::numeric(10,2) > 1",
        ),
        (
            MySql,
            "SELECT INSERT(phone, 4, 4, '****'), import, commit FROM t USE INDEX (idx_a)",
        ),
        (
            Sqlite,
            "SELECT json_extract(a, '$.b') FROM t WHERE c = 'x@y'",
        ),
        (Standard, "SELECT * FROM t USE INDEX (idx_a) WHERE a = 1"),
        (Standard, r"SELECT * FROM t WHERE a LIKE '%x\_%' ESCAPE '\'"),
        (
            SqlServer,
            "SELECT TOP 10 [use], t.[kill] FROM t ORDER BY 1 OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY",
        ),
        (Oracle, "SELECT q'[it's]' FROM dual WHERE ROWNUM <= 10"),
        (Sqlite, "WITH a AS (SELECT 1 AS n) SELECT n FROM a"),
        (
            Standard,
            "SELECT a.id, b.name FROM a LEFT JOIN b ON a.id = b.id WHERE a.note = '你好'",
        ),
    ] {
        let checked = ensure_readonly_query(sql, dialect).map_err(|e| e.to_string());
        assert_eq!(checked, Ok(()), "{sql}");
    }
}

#[test]
fn text_fixed_by_an_include_property_is_not_an_interpolation() {
    let safe = |fragment: &str, property: &str, before: &str| {
        let source = format!(
            "<mapper namespace=\"a.M\"><sql id=\"cols\">{fragment}</sql><select id=\"q\">{before}select <include refid=\"cols\"><property name=\"a\" value=\"{property}\"/></include> from t u</select></mapper>"
        );
        let mapper = parse_mapper(&source).unwrap();
        ensure_safe_statement(&source, &mapper, mapper.statement("q").unwrap()).is_ok()
    };
    assert!(safe("${a}.id, ${ a }.name", "u", ""));
    assert!(!safe("${a}.id, ${b}.name", "u", ""));
    assert!(!safe("${a}.id", "${user}", ""));
    // 同名的循环变量或 bind 变量是用户填的值。
    assert!(!safe(
        "<foreach collection=\"ids\" item=\"a\">${a}</foreach>",
        "u",
        ""
    ));
    assert!(!safe("${a}.id", "u", "<bind name=\"a\" value=\"x\"/>"));
    // 出了 include 就不是写死的了。
    assert!(!safe("${a}.id", "u", "${a}"));
}
