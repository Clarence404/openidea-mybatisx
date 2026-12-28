//! SQL 渲染、Wrapper 还原、日志还原和格式化的回归测试。
use std::collections::{HashMap, HashSet};

use openidea_plugin::Range;
use openidea_plugin::language_features::{Document, FormatOptions, LanguageFeatures};
use openidea_plugin::mock::MockHost;
use openidea_plugin::text::{offset, position};
use serde_json::{Value, json};

use crate::format::{format_sql, uppercase_sql};
use crate::sql_log::{parse_entries_detailed, references_ignored_table};
use crate::sql_preview::{render_with_mapper, sketch};
use crate::wrapper::{Chain, EntityInfo, analyze, entity_info, render};
use crate::xml::parse_mapper;

fn flat(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------- 动态 SQL ----------

fn mapper_sql(body: &str, params: Value) -> Result<String, String> {
    let xml = format!(
        "<mapper namespace=\"a.M\"><sql id=\"cols\">a, b</sql>\
         <sql id=\"by\">${{col}} = #{{id}}</sql><sql id=\"via\"><include refid=\"${{to}}\"/></sql>\
         <select id=\"x\">{body}</select></mapper>"
    );
    let mapper = parse_mapper(&xml).unwrap();
    render_with_mapper(&xml, &mapper, &mapper.statements[0], &params)
        .map(|sql| flat(&sql))
        .map_err(|error| error.to_string())
}

fn sql(body: &str, params: Value) -> String {
    mapper_sql(body, params).unwrap()
}

/// `<if test>` 是否成立。
fn holds(test: &str, params: Value) -> Result<bool, String> {
    mapper_sql(&format!("S<if test=\"{test}\"> YES</if>"), params).map(|sql| sql.contains("YES"))
}

#[test]
fn trim_adds_spaces_and_removes_whole_words_only() {
    let trim = |attributes: &str, body: &str| {
        sql(&format!("x <trim {attributes}>{body}</trim>"), json!({}))
    };
    let where_ = "prefix=\"WHERE\" prefixOverrides=\"AND |OR \"";
    assert_eq!(trim(where_, "and a = 1"), "x WHERE a = 1");
    assert_eq!(trim(where_, "order_no = 1"), "x WHERE order_no = 1");
    assert_eq!(trim(where_, "android = 1"), "x WHERE android = 1");
    assert_eq!(trim(where_, "  "), "x");
    assert_eq!(
        trim(
            "prefix=\"SET\" suffixOverrides=\",\" suffix=\"WHERE id = 1\"",
            "a = 1,"
        ),
        "x SET a = 1 WHERE id = 1"
    );
    assert_eq!(
        trim(
            "prefix=\"values (\" suffix=\")\" suffixOverrides=\",\"",
            "1, 2,"
        ),
        "x values (1, 2)"
    );
}

#[test]
fn where_and_set_drop_the_extra_joints() {
    for lead in ["and ", "AND\n", "or\t", "AND\r\n"] {
        assert_eq!(
            sql(&format!("x <where>{lead}a = 1</where>"), json!({})),
            "x WHERE a = 1",
            "{lead:?}"
        );
    }
    assert_eq!(
        sql("x <where>order_no = 1</where>", json!({})),
        "x WHERE order_no = 1"
    );
    assert_eq!(sql("x <where> </where>", json!({})), "x");
    assert_eq!(
        sql("x <set>, a = 1, b = 2,</set>", json!({})),
        "x SET a = 1, b = 2"
    );
}

#[test]
fn neighbouring_tags_do_not_stick_together() {
    assert_eq!(
        sql("where a = 1<if test=\"true\">and b = 2</if>", json!({})),
        "where a = 1 and b = 2"
    );
}

#[test]
fn foreach_writes_what_mybatis_writes() {
    let list = |attributes: &str, body: &str, params: Value| {
        sql(
            &format!(
                "x <where><foreach collection=\"ids\" item=\"i\" {attributes}>{body}</foreach></where>"
            ),
            params,
        )
    };
    let brackets = "open=\"id in (\" separator=\",\" close=\")\"";
    assert_eq!(
        list(brackets, "#{i}", json!({"ids": [1, 2]})),
        "x WHERE id in (1,2)"
    );
    assert_eq!(list(brackets, "#{i}", json!({"ids": []})), "x");
    assert_eq!(
        list(
            brackets,
            "<if test=\"i.id != null\">#{i.id}</if>",
            json!({"ids": [{"id": null}, {"id": 1}, {"id": null}, {"id": 3}]})
        ),
        "x WHERE id in (1,3)"
    );
    assert_eq!(
        list("separator=\"or\"", "name = #{i}", json!({"ids": [1, 2]})),
        "x WHERE name = 1 or name = 2"
    );
    // 遍历 Map：index 是键，item 是值。
    assert_eq!(
        list(
            "index=\"k\" separator=\"and\"",
            "${k} = #{i}",
            json!({"ids": {"a": 1, "b": 2}})
        ),
        "x WHERE a = 1 and b = 2"
    );
    assert_eq!(list("nullable=\"true\"", "#{i}", json!({"ids": null})), "x");
    let body = "<foreach collection=\"ids\" item=\"i\">#{i}</foreach>";
    assert!(mapper_sql(body, json!({"ids": null})).is_err());
}

#[test]
fn select_key_is_not_part_of_the_statement() {
    let xml = "<mapper namespace=\"a.M\"><insert id=\"x\">\
        <selectKey keyProperty=\"id\" order=\"BEFORE\" resultType=\"long\">select 1</selectKey>\
        insert into t values (#{id})</insert></mapper>";
    let mapper = parse_mapper(xml).unwrap();
    assert_eq!(
        sketch(xml, &mapper, &mapper.statements[0]).unwrap(),
        "insert into t values (#{id})"
    );
}

#[test]
fn cdata_is_plain_text_and_other_text_is_decoded() {
    assert_eq!(
        sql(
            "a <![CDATA[ flags & 4 <> 0 and '&lt;' ]]> b &lt;= 1",
            json!({})
        ),
        "a flags & 4 <> 0 and '&lt;' b <= 1"
    );
    assert!(mapper_sql("a & b", json!({})).is_err());
}

#[test]
fn include_understands_namespaces_and_properties() {
    assert_eq!(sql("<include refid=\"a.M.cols\"/>", json!({})), "a, b");
    assert_eq!(sql("<include refid=\"cols\"/>", json!({})), "a, b");
    let other = mapper_sql("<include refid=\"b.N.cols\"/>", json!({})).unwrap_err();
    assert!(other.contains("别的 Mapper"), "{other}");
    // `<property>` 只替换 `${}`；同名的 `#{}` 仍是参数。
    assert_eq!(
        sql(
            "<include refid=\"by\"><property name=\"col\" value=\"t.id\"/><property name=\"id\" value=\"no\"/></include>",
            json!({"id": 5})
        ),
        "t.id = 5"
    );
    assert_eq!(
        sql(
            "<include refid=\"via\"><property name=\"to\" value=\"cols\"/></include>",
            json!({})
        ),
        "a, b"
    );
}

#[test]
fn bind_joins_strings() {
    let like = |value: &str, params: Value| {
        mapper_sql(
            &format!("<bind name=\"p\" value=\"{value}\"/>a like #{{p}}"),
            params,
        )
    };
    let name = json!({"name": "x"});
    for value in [
        "'%' + name + '%'",
        "'%' + _parameter.name + '%'",
        "'%' + _parameter + '%'",
        "'%'.concat(name).concat('%')",
        "&quot;%&quot; + name.trim() + &quot;%&quot;",
    ] {
        assert_eq!(
            like(value, name.clone()).unwrap(),
            "a like '%x%'",
            "{value}"
        );
    }
    assert_eq!(
        like("'%' + n + '%'", json!({"n": 12})).unwrap(),
        "a like '%12%'"
    );
    let error = like("@a.b.C@wrap(name)", name.clone()).unwrap_err();
    assert!(error.contains("@a.b.C@wrap(name)"), "{error}");
    // 算不出来时可以自己填结果；没用到的变量不影响预览。
    assert_eq!(
        like("@a.b.C@wrap(name)", json!({"name": "x", "p": "y"})).unwrap(),
        "a like 'y'"
    );
    assert_eq!(
        sql(
            "<bind name=\"p\" value=\"@a.b.C@wrap(name)\"/>a",
            json!({"name": "x"})
        ),
        "a"
    );
}

#[test]
fn a_null_raw_value_is_empty() {
    assert_eq!(sql("a ${b} c", json!({"b": null})), "a c");
}

#[test]
fn test_expressions_compare_like_ognl() {
    for (test, params, expected) in [
        // 0 和空字符串比较时按数字算，条件不成立。
        ("s != null and s != ''", json!({"s": 0}), false),
        ("s != null and s != ''", json!({"s": 1}), true),
        ("s != null and s != ''", json!({"s": "0"}), true),
        ("code == '01'", json!({"code": "1"}), false),
        ("flag == 1", json!({"flag": true}), true),
        (
            "id == 9007199254740993",
            json!({"id": 9007199254740992i64}),
            false,
        ),
        ("n gte 2 and n lte 3 and n neq 4", json!({"n": 2}), true),
        // 单独一个变量只看是不是 null。
        ("name", json!({"name": ""}), true),
        ("name", json!({"name": null}), false),
        ("!ids.isEmpty()", json!({"ids": [1]}), true),
        ("ids.size > 0", json!({"ids": [1]}), true),
        ("ids.length == 0", json!({"ids": []}), true),
        ("page.size == 10", json!({"page": {"size": 10}}), true),
        ("t.equals('a')", json!({"t": "a"}), true),
        ("t == '1'.toString()", json!({"t": "1"}), true),
        ("t.trim().length() > 1", json!({"t": " ab "}), true),
        ("u.getName() == 'x'", json!({"u": {"name": "x"}}), true),
        ("list[0].id == 7", json!({"list": [{"id": 7}]}), true),
        ("a - 1 == 0", json!({"a": 1}), true),
        ("_parameter.eq == 1", json!({"eq": 1}), true),
        (
            "@org.apache.commons.lang3.StringUtils@isNotBlank(t)",
            json!({"t": " "}),
            false,
        ),
        (
            "ids != null and @cn.hutool.core.collection.CollUtil@isNotEmpty(ids)",
            json!({"ids": [1]}),
            true,
        ),
        // 数组和集合同 `''` 比较只是不相等。
        ("ids != null and ids != ''", json!({"ids": ["a"]}), true),
        ("interval.name() == 'DAY'", json!({"interval": "DAY"}), true),
    ] {
        assert_eq!(holds(test, params.clone()), Ok(expected), "{test} {params}");
    }
}

#[test]
fn what_mybatis_or_the_preview_cannot_evaluate_is_an_error() {
    for (test, params) in [
        ("n == 'abc'", json!({"n": 1})),
        ("u != ''", json!({"u": {"a": 1}})),
        ("u.name != null", json!({"u": null})),
        ("missing != null", json!({})),
        ("t.reverse()", json!({"t": "a"})),
        ("@a.B@isNotBlank(t)", json!({"t": "a"})),
        ("t == 'a", json!({"t": "a"})),
        ("a b", json!({"a": 1, "b": 1})),
    ] {
        assert!(holds(test, params.clone()).is_err(), "{test} {params}");
    }
}

// ---------- Wrapper ----------

const USER: &str = r#"
@TableName("t_user")
public class User {
  private static final long serialVersionUID = 1L;
  @TableId(type = IdType.AUTO) private Long id;
  @TableField("user_name") private String name;
  private Integer age;
  private String code;
  private String userID;
  @TableField(fill = FieldFill.INSERT) private Date createTime;
  @TableField(fill = FieldFill.UPDATE, value = "upd_time") private Date updateTime;
  @TableField(exist = false) private String extra;
}"#;

fn info(source: &str) -> EntityInfo {
    entity_info(&crate::java::parse_java(source).unwrap())
}

fn chains(body: &str) -> Vec<Chain> {
    analyze(&format!("class S {{ void m() {{ {body} }} }}"), "/S.java")
        .iter()
        // 面板把链传给网页再传回来，不能丢内容。
        .map(|chain| Chain::from_json(&chain.to_json()).unwrap())
        .collect()
}

fn render_as(chain: &Chain, entity: &str, disabled: &[&str]) -> crate::wrapper::RenderResult {
    render(
        chain,
        &HashMap::from([("User".to_owned(), info(entity))]),
        &disabled
            .iter()
            .map(|id| (*id).to_owned())
            .collect::<HashSet<_>>(),
    )
}

/// 还原出的 SQL；要求没有跳过的调用，也没有警告。
fn wrapper(body: &str) -> Vec<String> {
    chains(body)
        .iter()
        .map(|chain| {
            let out = render_as(chain, USER, &[]);
            assert!(out.skipped.is_empty(), "{body}: {:?}", out.skipped);
            assert!(out.warnings.is_empty(), "{body}: {:?}", out.warnings);
            flat(&out.sql)
        })
        .collect()
}

/// `selectList(new LambdaQueryWrapper<User>()<calls>)` 的条件部分。
fn conditions(calls: &str) -> String {
    let sql = wrapper(&format!(
        "m.selectList(new LambdaQueryWrapper<User>(){calls});"
    ));
    sql[0]
        .strip_prefix("SELECT * FROM t_user ")
        .unwrap()
        .to_owned()
}

/// 第一条链的（SQL、跳过的方法、警告）。
fn partial(body: &str) -> (String, Vec<String>, String) {
    let out = render_as(&chains(body)[0], USER, &[]);
    (flat(&out.sql), out.skipped, out.warnings.join("\n"))
}

#[test]
fn annotation_settings_are_not_column_names() {
    assert_eq!(
        conditions(".eq(User::getId, 1).ge(User::getCreateTime, d).le(User::getUpdateTime, d)"),
        "WHERE id = ? AND create_time >= ? AND upd_time <= ?"
    );
    // 每个大写字母前都有下划线，和 MyBatis-Plus 一样。
    assert_eq!(conditions(".eq(User::getUserID, 1)"), "WHERE user_i_d = ?");
}

#[test]
fn nested_conditions_use_every_method_and_switch() {
    assert_eq!(
        conditions(
            ".eq(User::getAge, 1).and(q -> q.like(true, User::getName, k).or().likeRight(User::getCode, k))"
        ),
        "WHERE age = ? AND (user_name LIKE ? OR code LIKE ?)"
    );
    assert_eq!(
        conditions(
            ".and(q -> q.between(User::getAge, 1, 2).or(x -> x.eq(User::getName, a).notIn(User::getCode, b, c)))"
        ),
        "WHERE (age BETWEEN ? AND ? OR (user_name = ? AND code NOT IN (?, ?)))"
    );
    assert_eq!(
        conditions(
            ".and(q -> { q.eq(User::getAge, 1); q.or(); q.isNull(User::getCode); }).not(q -> q.eq(User::getAge, 2))"
        ),
        "WHERE (age = ? OR code IS NULL) AND NOT (age = ?)"
    );
    let chain = &chains(
        "m.selectList(new LambdaQueryWrapper<User>().eq(User::getAge, 1).and(ok, q -> q.like(a, User::getName, k).or().like(b, User::getCode, k)));",
    )[0];
    let labels: Vec<_> = chain.toggles.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["ok", "a", "b"]);
    let shown = |disabled: &[&str]| flat(&render_as(chain, USER, disabled).sql);
    assert!(shown(&[]).ends_with("WHERE age = ? AND (user_name LIKE ? OR code LIKE ?)"));
    assert!(shown(&["t2"]).ends_with("WHERE age = ? AND (user_name LIKE ?)"));
    assert!(shown(&["t0"]).ends_with("WHERE age = ?"));
    // 括号里一条都不成立时，MyBatis-Plus 自己也会出错。
    let empty = render_as(chain, USER, &["t1", "t2"]);
    assert!(empty.sql.ends_with("WHERE age = ?") && !empty.warnings.is_empty());
}

#[test]
fn or_followed_by_and_group_is_and() {
    let group = |method: &str| {
        conditions(&format!(
            ".eq(User::getAge, 1).or().{method}(q -> q.eq(User::getAge, 2))"
        ))
    };
    assert_eq!(group("and"), "WHERE age = ? AND (age = ?)");
    assert_eq!(group("nested"), "WHERE age = ? OR (age = ?)");
    assert_eq!(group("or"), "WHERE age = ? OR (age = ?)");
    assert_eq!(
        conditions(".eq(User::getAge, 1).or(true).eq(User::getAge, 2)"),
        "WHERE age = ? OR age = ?"
    );
}

#[test]
fn unknown_calls_are_listed_and_do_not_hide_the_rest() {
    let list = |calls: &str| {
        let (sql, skipped, _) = partial(&format!(
            "m.selectList(new QueryWrapper<User>().eq(\"a\", 1){calls}.eq(\"b\", 2));"
        ));
        assert_eq!(sql, "SELECT * FROM t_user WHERE a = ? AND b = ?", "{calls}");
        skipped
    };
    assert_eq!(list(".customFilter(x)"), ["customFilter"]);
    assert_eq!(list(".allEq(map)"), ["allEq"]);
    assert_eq!(list(".eq(NAME, 1)"), ["eq"]);
    assert_eq!(list(".groupBy(columns)"), ["groupBy"]);
    assert_eq!(list(".last(LIMIT_ONE)"), ["last"]);
    assert_eq!(list(".and(this::filter)"), ["and"]);
    let (sql, skipped, _) = partial(
        "m.selectList(new QueryWrapper<User>().and(q -> q.eq(\"a\", 1).allEq(map).orderByAsc(\"b\")));",
    );
    assert_eq!(sql, "SELECT * FROM t_user WHERE (a = ?)");
    assert_eq!(skipped, ["allEq", "and → orderBy / groupBy / last"]);
}

#[test]
fn every_condition_method_is_restored() {
    assert_eq!(
        conditions(
            ".in(User::getAge, 18, 20, 30).notLikeLeft(User::getName, k).in(User::getCode, codes)"
        ),
        "WHERE age IN (?, ?, ?) AND user_name NOT LIKE ? AND code IN (?)"
    );
    assert_eq!(
        wrapper(
            "m.selectList(new QueryWrapper<User>().inSql(\"id\", \"select id from x\").gtSql(\"age\", \"select 1\"));"
        ),
        ["SELECT * FROM t_user WHERE id IN (select id from x) AND age > (select 1)"]
    );
    assert_eq!(
        wrapper(
            "m.selectList(new QueryWrapper<User>().apply(\"date(x) = {0} and y = {1}\", d, e).exists(\"select 1 where z = {0,jdbcType=INTEGER}\", z).groupBy(\"a\", \"b\").having(\"sum(age) > {0}\", 10));"
        ),
        [
            "SELECT * FROM t_user WHERE date(x) = ? and y = ? AND EXISTS (select 1 where z = ?) GROUP BY a, b HAVING sum(age) > ?"
        ]
    );
    // 花括号里不是参数序号时原样保留。
    assert_eq!(
        wrapper("m.selectList(new QueryWrapper<User>().apply(\"tags @> '{a}'\"));"),
        ["SELECT * FROM t_user WHERE tags @> '{a}'"]
    );
    assert_eq!(
        wrapper(
            "s.lambdaUpdate().setIncrBy(User::getAge, 1).setSql(\"code = {0}\", c).eq(User::getId, 2).update();"
        ),
        ["UPDATE t_user SET age = age + 1, code = ? WHERE id = ?"]
    );
}

#[test]
fn parameters_follow_the_order_in_the_sql() {
    let out = render_as(
        &chains(
            "m.update(null, new LambdaUpdateWrapper<User>().eq(User::getId, id).set(User::getName, name));",
        )[0],
        USER,
        &[],
    );
    assert_eq!(
        flat(&out.sql),
        "UPDATE t_user SET user_name = ? WHERE id = ?"
    );
    let sources: Vec<_> = out
        .params
        .iter()
        .map(|p| (&p["index"], &p["source"]))
        .collect();
    assert_eq!(
        sources,
        [(&json!(1), &json!("name")), (&json!(2), &json!("id"))]
    );
}

#[test]
fn text_joined_with_variables_is_marked() {
    let (sql, skipped, warnings) = partial(
        "m.selectList(new LambdaQueryWrapper<User>().eq(User::getAge, 1).last(\"limit \" + size));",
    );
    assert_eq!(sql, "SELECT * FROM t_user WHERE age = ? limit ?");
    assert!(
        skipped.is_empty() && warnings.contains("size"),
        "{warnings}"
    );
    // 字面量之间的拼接、转义和文本块都能算出来。
    assert_eq!(
        wrapper(
            "m.selectList(new QueryWrapper<User>().apply(\"a = 'x\\\"' \" + \"and b = \" + 1).last(\"\"\"\n limit 1\n \"\"\"));"
        ),
        ["SELECT * FROM t_user WHERE a = 'x\"' and b = 1 limit 1"]
    );
}

#[test]
fn first_last_and_comment_go_where_mybatis_plus_puts_them() {
    assert_eq!(
        wrapper(
            "m.selectList(new LambdaQueryWrapper<User>().last(\"limit 1\").last(\"limit 2\").first(\"/*master*/\").comment(\"c\").eq(User::getAge, 1));"
        ),
        ["/*master*/ SELECT * FROM t_user WHERE age = ? limit 2 /*c*/"]
    );
}

#[test]
fn if_and_else_are_shown_one_at_a_time() {
    let chain = &chains(
        "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); \
         if (a) { w.eq(User::getAge, 1); w.eq(User::getCode, 1); } \
         else if (b) w.eq(User::getAge, 2); else { w.eq(User::getAge, 3).isNull(User::getCode); } \
         w.eq(User::getName, n); m.selectList(w);",
    )[0];
    let labels: Vec<_> = chain.toggles.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["if (a)", "if (b)"]);
    let shown = |disabled: &[&str]| {
        flat(&render_as(chain, USER, disabled).sql).replace("SELECT * FROM t_user WHERE ", "")
    };
    assert_eq!(shown(&[]), "age = ? AND code = ? AND user_name = ?");
    assert_eq!(shown(&["t0"]), "age = ? AND user_name = ?");
    assert_eq!(
        shown(&["t0", "t1"]),
        "age = ? AND code IS NULL AND user_name = ?"
    );
}

#[test]
fn a_loop_is_pointed_out() {
    let (_, _, warnings) = partial(
        "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); for (int i : xs) { w.or().eq(User::getAge, i); } m.selectList(w);",
    );
    assert!(warnings.contains("循环"), "{warnings}");
}

#[test]
fn a_new_wrapper_in_the_same_variable_is_another_query() {
    assert_eq!(
        wrapper(
            "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); w.eq(User::getAge, 1); w = w.eq(User::getId, 1); m.selectList(w); \
             w = new LambdaQueryWrapper<>(); w.eq(User::getCode, 2); m.delete(w);"
        ),
        [
            "SELECT * FROM t_user WHERE age = ? AND id = ?",
            "DELETE FROM t_user WHERE code = ?"
        ]
    );
    // 声明和赋值分开、两个分支各建一个：后面共同的条件两边都有。
    assert_eq!(
        wrapper(
            "LambdaQueryWrapper<User> w; if (x) { w = new LambdaQueryWrapper<User>().eq(User::getAge, 1); } \
             else { w = new LambdaQueryWrapper<User>().eq(User::getAge, 2).isNull(User::getCode); } w.eq(User::getId, 3); m.selectList(w);"
        )
        .len(),
        2
    );
}

#[test]
fn conditions_that_cannot_be_seen_are_pointed_out() {
    for (body, hint) in [
        (
            "LambdaQueryWrapper<User> w = base(q); w.eq(User::getAge, 1); m.selectList(w);",
            "base(q)",
        ),
        (
            "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); w.eq(User::getAge, 1); addScope(w); m.selectList(w);",
            "addScope",
        ),
        (
            "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(user); w.eq(User::getAge, 1); m.selectList(w);",
            "user",
        ),
        (
            "m.selectWithRoles(new LambdaQueryWrapper<User>().eq(User::getAge, 1));",
            "selectWithRoles",
        ),
        (
            "m.update(user, new LambdaUpdateWrapper<User>().eq(User::getAge, 1));",
            "SET",
        ),
        (
            "m.selectList(new LambdaQueryWrapper<User>().orderBy(true, asc, User::getAge));",
            "asc",
        ),
        (
            "m.selectList(new QueryWrapper<User>().select(User.class, f -> true));",
            "select",
        ),
        ("s.query().eq(\"a\", 1).list();", "entity"),
    ] {
        let (_, _, warnings) = partial(body);
        assert!(warnings.contains(hint), "{body}: {warnings}");
    }
    let chain = &chains("m.selectList(new LambdaQueryWrapper<User>().eq(User::getAge, 1));")[0];
    let unknown = render(chain, &HashMap::new(), &HashSet::new());
    assert!(
        unknown.warnings[0].contains("User"),
        "{:?}",
        unknown.warnings
    );
}

#[test]
fn counts_are_counts_for_variables_too() {
    assert_eq!(
        wrapper(
            "LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); w.eq(User::getAge, 1); Long n = m.selectCount(w);"
        ),
        ["SELECT COUNT(*) FROM t_user WHERE age = ?"]
    );
}

#[test]
fn logical_deletion_is_an_update() {
    let entity = |annotation: &str, ty: &str| {
        format!(
            "@TableName(\"t_user\") public class User {{ private Integer age; {annotation} private {ty} deleted; }}"
        )
    };
    let run = |entity: &str, call: &str| {
        let out = render_as(&chains(call)[0], entity, &[]);
        (flat(&out.sql), out.warnings.len())
    };
    let delete =
        "m.delete(new LambdaQueryWrapper<User>().eq(User::getAge, 1).or().eq(User::getAge, 2));";
    let list = "m.selectList(new LambdaQueryWrapper<User>().orderByAsc(User::getAge));";
    let default = entity("@TableLogic", "Integer");
    assert_eq!(
        run(&default, delete),
        (
            "UPDATE t_user SET deleted = 1 WHERE deleted = 0 AND (age = ? OR age = ?)".into(),
            1
        )
    );
    assert_eq!(
        run(&default, list),
        (
            "SELECT * FROM t_user WHERE deleted = 0 ORDER BY age ASC".into(),
            1
        )
    );
    let stated = entity("@TableLogic(value = \"N\", delval = \"Y\")", "String");
    assert_eq!(
        run(&stated, delete),
        (
            "UPDATE t_user SET deleted = 'Y' WHERE deleted = 'N' AND (age = ? OR age = ?)".into(),
            0
        )
    );
    let null = entity(
        "@TableLogic(value = \"null\", delval = \"now()\")",
        "LocalDateTime",
    );
    assert_eq!(
        run(&null, delete),
        (
            "UPDATE t_user SET deleted = now() WHERE deleted IS NULL AND (age = ? OR age = ?)"
                .into(),
            0
        )
    );
    assert_eq!(
        run(&entity("", "Integer"), delete).0,
        "DELETE FROM t_user WHERE age = ? OR age = ?"
    );
}

#[test]
fn fields_of_a_superclass_can_be_added() {
    let mut user =
        info("public class User extends BaseEntity { @TableField(\"n\") private String name; }");
    let chain = &chains(
        "m.delete(new LambdaQueryWrapper<User>().eq(User::getName, 1).eq(User::getCreator, 2));",
    )[0];
    let run = |user: &EntityInfo| {
        render(
            chain,
            &HashMap::from([("User".to_owned(), user.clone())]),
            &HashSet::new(),
        )
    };
    assert!(run(&user).warnings.iter().any(|w| w.contains("BaseEntity")));
    let base = "public class BaseEntity { @TableField(\"create_by\") private String creator; private String name; @TableLogic(value = \"0\", delval = \"1\") private int del; }";
    user.add_fields(&crate::java::parse_java(base).unwrap());
    let out = run(&user);
    assert_eq!(
        flat(&out.sql),
        "UPDATE user SET del = 1 WHERE del = 0 AND (n = ? AND create_by = ?)"
    );
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn fluent_queries_of_a_service_are_found() {
    let source = "class S extends ServiceImpl<UserMapper, User> { void m() {\n\
        query().eq(\"a\", 1).list();\n\
        this.update().set(\"a\", 1).eq(\"b\", 2).update();\n\
        var q = lambdaQuery().eq(User::getAge, 1); q.isNull(User::getCode); q.list();\n\
        jdbc.query(); em.query().where(x).list(); m.update(); } }";
    let sql: Vec<_> = analyze(source, "/S.java")
        .iter()
        .map(|chain| flat(&render_as(chain, USER, &[]).sql))
        .collect();
    assert_eq!(
        sql,
        [
            "SELECT * FROM t_user WHERE a = ?",
            "UPDATE t_user SET a = ? WHERE b = ?",
            "SELECT * FROM t_user WHERE age = ? AND code IS NULL"
        ]
    );
}

#[test]
fn comments_between_arguments_are_ignored() {
    assert_eq!(
        wrapper(
            "m.selectList(new QueryWrapper<User>().select(\"a\", // 主键\n \"b\" /* 名称 */).eq(\"url\", \"http://x\"));"
        ),
        ["SELECT a, b FROM t_user WHERE url = ?"]
    );
}

// ---------- 日志 ----------

/// 还原结果，失败的以 `ERR` 开头。
fn log(text: &str) -> Vec<String> {
    match parse_entries_detailed(text) {
        Ok(outcome) => outcome
            .entries
            .into_iter()
            .map(|entry| entry.executable_sql)
            .chain(outcome.errors.iter().map(|error| format!("ERR {error}")))
            .collect(),
        Err(error) => vec![format!("ERR {error}")],
    }
}

#[test]
fn every_row_of_a_batch_is_restored() {
    assert_eq!(
        log(
            "==>  Preparing: INSERT INTO t (a) VALUES (?)\n==> Parameters: 1(Integer)\n==> Parameters: 2(Integer)\n<==    Updates: 2\n"
        ),
        [
            "INSERT INTO t (a) VALUES (1)",
            "INSERT INTO t (a) VALUES (2)"
        ]
    );
    assert_eq!(
        log(
            "Hibernate: insert into t values (?, ?)\nbinding parameter (1:INTEGER) <- [1]\nbinding parameter (2:VARCHAR) <- [a]\nbinding parameter (1:INTEGER) <- [2]\nbinding parameter (2:VARCHAR) <- [null]\n"
        ),
        [
            "insert into t values (1, 'a')",
            "insert into t values (2, NULL)"
        ]
    );
}

#[test]
fn interleaved_threads_keep_their_own_parameters() {
    let line = |thread: &str, logger: &str, text: &str| {
        format!(
            "2026-01-02 10:00:00.{} DEBUG 1 --- [{thread}] {logger} : {text}\n",
            thread.len()
        )
    };
    let select = "==>  Preparing: SELECT * FROM a WHERE id = ?";
    let delete = "==>  Preparing: DELETE FROM b WHERE id = ?";
    let text = line("exec-1", "c.A.x", select)
        + &line("exec-22", "c.B.y", delete)
        + &line("exec-22", "c.B.y", "==> Parameters: 22(Integer)")
        + &line("exec-1", "c.A.x", "==> Parameters: 11(Integer)");
    assert_eq!(
        log(&text),
        [
            "SELECT * FROM a WHERE id = 11",
            "DELETE FROM b WHERE id = 22"
        ]
    );
    let text = [
        line("exec-1", "org.hibernate.SQL", "select * from a where id=?"),
        line("exec-22", "org.hibernate.SQL", "delete from b where id=?"),
        line(
            "exec-1",
            "o.h.o.jdbc.bind",
            "binding parameter (1:BIGINT) <- [11]",
        ),
        line(
            "exec-22",
            "o.h.o.jdbc.bind",
            "binding parameter (1:BIGINT) <- [22]",
        ),
    ]
    .concat();
    assert_eq!(
        log(&text),
        ["select * from a where id=11", "delete from b where id=22"]
    );
}

#[test]
fn interleaving_without_thread_names_is_not_guessed() {
    let out = log(
        "==>  Preparing: SELECT * FROM a WHERE id = ?\n==>  Preparing: DELETE FROM b WHERE id = ?\n==> Parameters: 11(Integer)\n==> Parameters: 22(Integer)\n==>  Preparing: SELECT 1\n==> Parameters: \n",
    );
    assert_eq!(out[0], "SELECT 1");
    assert!(
        out.len() == 3 && out[1..].iter().all(|e| e.contains("交错")),
        "{out:?}"
    );
}

#[test]
fn a_statement_without_parameters_does_not_take_the_next_ones() {
    let out = log(
        "==>  Preparing: SELECT * FROM a WHERE id = ?\n==>  Preparing: SELECT * FROM b WHERE id = ?\n==> Parameters: 2(Integer)\n",
    );
    assert_eq!(out[0], "SELECT * FROM b WHERE id = 2");
    assert!(out[1].starts_with("ERR 第 1 条"), "{out:?}");
}

#[test]
fn values_keep_every_character() {
    let one = |parameters: &str, count: usize| {
        let marks = vec!["?"; count].join(",");
        log(&format!(
            "x : ==>  Preparing: INSERT INTO t VALUES ({marks})\r\nx : ==> Parameters: {parameters}\r\nx : <==    Updates: 1\r\n"
        ))
    };
    for (parameters, count, expected) in [
        (
            "1(Integer),  x (String), ,1,2,(String)",
            3,
            "1,' x ',',1,2,'",
        ),
        (
            "it's ? 中文，（）(String), C:\\new(String)",
            2,
            "'it''s ? 中文，（）','C:\\new'",
        ),
        ("line1\nline2(String), 5(Integer)", 2, "'line1\nline2',5"),
        (
            "{\n  \"a\": [\n    [1]\n  ]\n}(String)",
            1,
            "'{\n  \"a\": [\n    [1]\n  ]\n}'",
        ),
        ("null, null(String), (String)", 3, "NULL,'null',''"),
        (
            "张三(Manager), 李四(String), 5(Integer)",
            2,
            "'张三(Manager), 李四',5",
        ),
        ("null, x(String)", 1, "'null, x'"),
        (
            "true(Boolean), 1.5E+3(BigDecimal), 2026-01-02T03:04:05(LocalDateTime)",
            3,
            "TRUE,1.5E+3,'2026-01-02 03:04:05'",
        ),
        ("1(Integer),2(Integer)", 2, "1,2"),
    ] {
        assert_eq!(
            one(parameters, count),
            [format!("INSERT INTO t VALUES ({expected})")]
        );
    }
    assert!(one("[B@1a2b(byte[])", 1)[0].starts_with("ERR"));
    assert!(one("1(Integer)", 2)[0].contains("2 个占位符"));
}

#[test]
fn a_broken_line_does_not_swallow_a_long_log() {
    let noise = "some output (without a time)\n".repeat(50_000);
    let out = log(&format!(
        "==>  Preparing: SELECT ?, ?\n==> Parameters: 1(Integer)\n{noise}==>  Preparing: SELECT ?\n==> Parameters: 2(Integer)\n"
    ));
    assert_eq!(out[0], "SELECT 2");
    assert_eq!(out.len(), 2);
}

#[test]
fn hibernate_logs_are_restored_in_every_style() {
    let expected = ["select u.id from user u where u.id=1"];
    let formatted =
        "\n    select\n        u.id\n    from\n        user u\n    where\n        u.id=?\n";
    let bind =
        "TRACE 1 --- [main] org.hibernate.orm.jdbc.bind : binding parameter (1:BIGINT) <- [1]\n";
    let logger = "DEBUG 1 --- [main] org.hibernate.SQL          :";
    let single = " select u.id from user u where u.id=?\n";
    for text in [
        format!("Hibernate: {formatted}{bind}"),
        format!("{logger} {formatted}{bind}"),
        format!("{logger}{single}{bind}"),
        // 两个开关都开着，同一条语句打两遍。
        format!("Hibernate:{single}{logger}{single}{bind}"),
        format!("{logger}{single}Hibernate:{single}{bind}"),
    ] {
        let out: Vec<_> = log(&text).iter().map(|sql| flat(sql)).collect();
        assert_eq!(out, expected, "{text}");
    }
    let bound = |line: &str| log(&format!("Hibernate: insert into t values (?)\n{line}\n"));
    assert_eq!(
        bound("binding parameter (1:VARCHAR) <- [[\"a\",\"b\"]]"),
        ["insert into t values ('[\"a\",\"b\"]')"]
    );
    assert_eq!(
        bound("binding parameter [1] as [VARCHAR] - [l1\nl2]"),
        ["insert into t values ('l1\nl2')"]
    );
    assert_eq!(
        bound("binding parameter (1:BOOLEAN) <- [true]"),
        ["insert into t values (TRUE)"]
    );
}

#[test]
fn p6spy_logs_are_restored_in_every_style() {
    let head = "1609459200000|5|statement|connection 0|url jdbc:mysql://localhost/db|";
    for (text, expected) in [
        (format!("{head}SELECT * FROM t WHERE id = ?|SELECT * FROM t WHERE id = 1\n"), "SELECT * FROM t WHERE id = 1"),
        (format!("{head}SELECT a || b FROM t|SELECT a || b FROM t\n"), "SELECT a || b FROM t"),
        (
            format!("{head}SELECT a || ? FROM t WHERE c = ?|SELECT a || 'x|y?' FROM t WHERE c = 'z'\n"),
            "SELECT a || 'x|y?' FROM t WHERE c = 'z'",
        ),
        (
            "#1609459200 | took 5ms | statement | connection 0| url jdbc:mysql://localhost/db\nSELECT *\nFROM t WHERE id = ?\nSELECT *\nFROM t WHERE id = 1;\n".to_owned(),
            "SELECT *\nFROM t WHERE id = 1",
        ),
        (" Consume Time：5 ms 2026-01-02 10:00:00\n Execute SQL：SELECT * FROM t WHERE id = 1\n".to_owned(), "SELECT * FROM t WHERE id = 1"),
    ] {
        assert_eq!(log(&text), [expected], "{text}");
    }
}

#[test]
fn druid_and_log4jdbc_logs_are_restored() {
    let druid = |parameters: &str, types: &str| {
        log(&format!(
            "DEBUG d.sql.Statement - {{conn-10001, pstmt-20000}} created. SELECT *\nFROM t WHERE name = ? AND id = ?\n\
             DEBUG d.sql.Statement - {{conn-10001, pstmt-20000}} Parameters : [{parameters}]\n\
             DEBUG d.sql.Statement - {{conn-10001, pstmt-20000}} Types : [{types}]\n\
             DEBUG d.sql.Statement - {{conn-10001, pstmt-20000, rs-50000}} query executed. 1.25 millis. SELECT *\nFROM t WHERE name = ? AND id = ?\n"
        ))
    };
    assert_eq!(
        druid("bob, 7", "VARCHAR, BIGINT"),
        ["SELECT *\nFROM t WHERE name = 'bob' AND id = 7"]
    );
    assert_eq!(
        druid("12, null", "VARCHAR, NULL"),
        ["SELECT *\nFROM t WHERE name = '12' AND id = NULL"]
    );
    assert!(druid("a, b, 7", "VARCHAR, BIGINT")[0].starts_with("ERR"));
    assert_eq!(
        log(
            "INFO  jdbc.sqlonly - SELECT * FROM t WHERE id = 1\nINFO  jdbc.sqltiming - SELECT * FROM t WHERE id = 1\n {executed in 5 msec}\n"
        ),
        ["SELECT * FROM t WHERE id = 1"]
    );
}

#[test]
fn ordinary_lines_are_not_taken_for_sql() {
    assert_eq!(
        log(
            "==>  Preparing: SELECT * FROM t WHERE id = ?\nWARN slow sql: took 5ms\n### SQL: SELECT * FROM t WHERE id = ?\n==> Parameters: 1(Integer)\n"
        ),
        ["SELECT * FROM t WHERE id = 1"]
    );
}

#[test]
fn quoted_tables_can_be_ignored() {
    let ignored = ["sys_log".to_owned()];
    for sql in [
        "select * from `sys_log` where a = 1",
        "insert into \"app\".\"sys_log\" values (1)",
        "select * from sys_log",
    ] {
        assert!(references_ignored_table(sql, &ignored), "{sql}");
    }
    assert!(!references_ignored_table(
        "select 'from sys_log' from `t`",
        &ignored
    ));
}

#[test]
fn one_broken_statement_does_not_stop_the_clipboard_command() {
    let mock = MockHost::install();
    mock.set_clipboard(Some("==>  Preparing: SELECT ?\n==>  Preparing: SELECT * FROM t WHERE id = ?\n==> Parameters: 1(Integer)\n"), None);
    let message = crate::sql_log::convert_clipboard().unwrap();
    assert!(
        message.contains("SELECT * FROM t WHERE id = 1") && message.contains("1 条"),
        "{message}"
    );
}

// ---------- 格式化 ----------

/// 整个文件或一个选区格式化之后的全文。
fn formatted(text: &str, range: Option<(usize, usize)>) -> String {
    let doc = Document {
        path: "/a.sql".into(),
        language: "sql".into(),
        version: 1,
        text: text.into(),
    };
    let options = FormatOptions {
        tab_size: 4,
        insert_spaces: true,
    };
    let range = range.map(|(start, end)| Range::new(position(text, start), position(text, end)));
    let edits = crate::language::MybatisLanguage
        .format(&doc, range, options)
        .unwrap();
    let mut out = text.to_owned();
    for edit in edits {
        let start = offset(text, edit.range.start).unwrap();
        let end = offset(text, edit.range.end).unwrap();
        out.replace_range(start..end, &edit.text);
    }
    out
}

#[test]
fn only_keywords_change_case() {
    for (source, expected) in [
        (
            "select 1 from t where s = 'in' and m = 'a and b'",
            "SELECT 1 FROM t WHERE s = 'in' AND m = 'a and b'",
        ),
        (
            "select \"order\", `group`, [set] from \"user\"",
            "SELECT \"order\", `group`, [set] FROM \"user\"",
        ),
        (
            "select 1 -- don't select\nfrom t where a = 'in'",
            "SELECT 1 -- don't select\nFROM t WHERE a = 'in'",
        ),
        ("/*+ index(t in) */ select 1", "/*+ index(t in) */ SELECT 1"),
        (
            "select count(*) as count, max(a) max from t",
            "SELECT COUNT(*) AS count, MAX(a) max FROM t",
        ),
        (
            "select t.order, offset, end from t limit 1 offset 2",
            "SELECT t.order, offset, end FROM t LIMIT 1 OFFSET 2",
        ),
        (
            "select case when a then 1 else 2 end as end from t",
            "SELECT CASE WHEN a THEN 1 ELSE 2 END AS end FROM t",
        ),
        (
            "with x as (select 1) select #{order} as ${as} from x",
            "with x AS (SELECT 1) SELECT #{order} AS ${as} FROM x",
        ),
        (
            "select $$ select in $$, $a$ or $a$ from t",
            "SELECT $$ select in $$, $a$ or $a$ FROM t",
        ),
        ("select 'it''s in' from t", "SELECT 'it''s in' FROM t"),
    ] {
        assert_eq!(uppercase_sql(source), expected);
    }
    // 反斜杠是不是转义取决于数据库，两种读法下的字符串都不动。
    for source in [
        "select 'it\\'s in' , 'or' from t",
        "select 'C:\\' , 'or' from t",
    ] {
        let out = uppercase_sql(source);
        assert!(out.contains("'or'") && !out.contains("IN'"), "{out}");
    }
}

#[test]
fn formatting_a_file_keeps_literals_and_the_last_newline() {
    assert_eq!(
        formatted("insert into t values ('l1\n   and\n\n\n  end ')\n", None),
        "INSERT INTO t VALUES ('l1\n   and\n\n\n  end ')\n"
    );
    assert_eq!(
        formatted("/*\n   select\n */\n  select a\r\nfrom t", None),
        "/*\r\n   select\r\n */\r\nSELECT a\r\n    FROM t"
    );
    for source in [
        "select * from (\nselect 1\nfrom t\n) x\nwhere a in (\n1,\n2\n)",
        "select case\nwhen a then (1)\nend\nfrom t\n\n\n\nwhere (a)\nand (\nb = '('\n)\n",
        "create table t (\nid int, -- (\nname varchar(20)\n);\nselect 'x\n  y'\n",
        "/*\n*/ select a\n b\n  end",
    ] {
        let once = format_sql(source);
        assert_eq!(format_sql(&once), once, "{source}");
    }
}

/// 排一次的结果；再排一次不能有变化。
fn script(source: &str) -> String {
    let once = format_sql(source);
    assert_eq!(format_sql(&once), once, "{source}");
    once
}

#[test]
fn rows_and_table_options_do_not_shift_the_rest_of_a_script() {
    assert_eq!(
        script(
            "delete from t;\n\ninsert into t (id, name) values\n(1, 'a'),\n(2, 'b (');\n\ncreate table u (\n  id bigint, -- (\n  primary key (id)\n) engine=innodb comment='(';\nupdate u set id = 1;\n"
        ),
        "DELETE FROM t;\n\nINSERT INTO t (id, name) VALUES\n(1, 'a'),\n(2, 'b (');\n\ncreate table u (\n    id bigint, -- (\n    primary key (id)\n) engine=innodb comment='(';\nUPDATE u SET id = 1;\n"
    );
    // 字符串跨行时，后半行里的 `);` 也算数。
    assert_eq!(
        script("insert into t values ('a (\n  b);', 1);\ninsert into t values (2);"),
        "INSERT INTO t VALUES ('a (\n  b);', 1);\nINSERT INTO t VALUES (2);"
    );
}

#[test]
fn every_statement_of_a_script_starts_afresh() {
    // 查询后面没写分号时，GO、空行和顶格写的 SELECT、END 之类也表示新的一条。
    assert_eq!(
        script(
            "select a\nfrom t\ngo\ncreate table u\n(\nid int\n)\non [primary]\ngo\nselect b\nfrom t\n\n-- 说明\nexec p\nbegin\nselect c\nfrom t\nupdate t set c = 1\nselect d\nfrom t\nend"
        ),
        "SELECT a\n    FROM t\ngo\ncreate table u\n(\n    id int\n)\nON [primary]\ngo\nSELECT b\n    FROM t\n\n-- 说明\nexec p\nbegin\nSELECT c\n    FROM t\nUPDATE t SET c = 1\nSELECT d\n    FROM t\nend"
    );
}

#[test]
fn indented_lines_outside_queries_stay_one_level_in() {
    // 看不出是续行还是新语句，也看不出在不在存储过程里，所以照原来有没有缩进。
    assert_eq!(
        script(
            "exec p\n      'a', N'b';\nalter table t\n  alter column c drop not null,\n  add constraint k primary key (id);\nupdate t set\n\ta = 1\nwhere id = 1;"
        ),
        "exec p\n    'a', N'b';\nalter table t\n    alter column c drop NOT NULL,\n    add constraint k primary key (id);\nUPDATE t SET\n    a = 1\nWHERE id = 1;"
    );
    assert_eq!(
        script(
            "create procedure p()\nbegin\n  declare a int;\n  select b\n  from t;\n  if a = 1 then\n    set a = 2;\n  end if;\nend;\n/\ndrop table t;"
        ),
        "create procedure p()\nbegin\n    declare a int;\n    SELECT b\n    FROM t;\n    if a = 1 THEN\n    SET a = 2;\n    end if;\nend;\n/\ndrop table t;"
    );
    // 整段一起缩进过，比如从 Java 代码里复制来的，只看彼此的位置。
    assert_eq!(
        script("    update t set\n      a = 1\n    where b = 2;\n    delete from u;"),
        "UPDATE t SET\n    a = 1\nWHERE b = 2;\nDELETE FROM u;"
    );
}

#[test]
fn lines_in_parentheses_are_one_level_below_the_line_that_opened_them() {
    assert_eq!(
        script(
            "select * from a\nwhere id in (\nselect b.id from b\nwhere b.x in ((1),\n(2))\n)\nand y = 1;\nselect 1"
        ),
        "SELECT * FROM a\n    WHERE id IN (\n        SELECT b.id FROM b\n        WHERE b.x IN ((1),\n            (2))\n    )\n    AND y = 1;\nSELECT 1"
    );
    assert_eq!(
        script("with a as (\nselect 1\n),\nb as (\nselect 2\n)\nselect * from a, b"),
        "with a AS (\n    SELECT 1\n),\nb AS (\n    SELECT 2\n)\nSELECT * FROM a, b"
    );
}

/// mysqldump 把一张表的数据写在一行里，几百 KB 很平常；命令超过 5 秒会被宿主中断。
#[test]
fn a_very_long_line_is_formatted_quickly() {
    let rows = "(1,'name','2024-01-01 10:00:00',NULL),".repeat(5400);
    let started = std::time::Instant::now();
    format_sql(&format!("insert into t values {rows}(2,'x');"));
    let took = started.elapsed();
    assert!(took.as_secs() < 1, "{} KB: {took:?}", rows.len() / 1024);
}

#[test]
fn formatting_a_selection_does_not_join_words() {
    let text = "select a\nfrom t\nwhere x = 'a in b'\n";
    // 选中前两行，选区到第三行开头为止。
    assert_eq!(
        formatted(text, Some((0, 16))),
        "SELECT a\n    FROM t\nwhere x = 'a in b'\n"
    );
    // 从一行中间选到另一行中间。
    assert_eq!(
        formatted(text, Some((6, 14))),
        "select a\nFROM t\nwhere x = 'a in b'\n"
    );
    // 选区从字符串里面开始。
    let inside = text.find("in b").unwrap();
    assert_eq!(formatted(text, Some((inside, text.len()))), text);
}

#[test]
fn mapper_formatting_follows_strings_across_tags() {
    let format = |body: &str| {
        let source = format!("<mapper namespace=\"a.M\"><select id=\"x\">{body}</select></mapper>");
        let mut out = source.clone();
        for edit in crate::language::format_mapper(&source).iter().rev() {
            let start = offset(&source, edit.range.start).unwrap();
            let end = offset(&source, edit.range.end).unwrap();
            out.replace_range(start..end, &edit.text);
        }
        out.split_once("id=\"x\">")
            .unwrap()
            .1
            .split_once("</select>")
            .unwrap()
            .0
            .to_owned()
    };
    assert_eq!(
        format(
            "select '中<if test=\"a\"> or </if>in' as <if test=\"b\">count</if> from t where a &lt; 1 and b = &apos;in&apos;"
        ),
        "SELECT '中<if test=\"a\"> or </if>in' AS <if test=\"b\">count</if> FROM t WHERE a &lt; 1 AND b = &apos;in&apos;"
    );
    assert_eq!(
        format("select a -- don't\n<where>and b = 'in'</where>"),
        "SELECT a -- don't\n<where>AND b = 'in'</where>"
    );
}

// ---------- 稳健性 ----------

#[test]
fn cut_or_odd_input_never_panics() {
    let java = "class S { void 方法() { LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>(); if (a) { w.eq(ok, User::getName, \"中,文(\").and(q -> q.eq(User::getAge, 1).or().isNull(User::getCode)); } else w.last(\"limit \" + n);\r\n w = w.apply(\"x{0}\", '中'); mapper.selectList(w); } }";
    let logs = "[中] ==>  Preparing: INSERT INTO t VALUES (?,?)\r\n[中] ==> Parameters: 中，文(String), null\r\nHibernate: select ?\nbinding parameter [1] as [VARCHAR] - [中文]\n1|5|statement|connection 0|url x|SELECT '中', ?|SELECT '中', 1\n{conn-1, pstmt-2} created. select ?\n{conn-1, pstmt-2} Parameters : [中]\n{conn-1, pstmt-2} Types : [VARCHAR]\n Execute SQL：select 1\n";
    let sql = "select '中文\\'' from t where a = #{a,jdbcType=VARCHAR} -- 注释\n(\n$$1$$\n) # 中\n/* 中 */";
    let xml = "<mapper namespace=\"a.M\"><sql id=\"c\">列${p}</sql><select id=\"x\"><!-- 注 --><bind name=\"b\" value=\"'中' + a\"/>select <include refid=\"c\"><property name=\"p\" value=\"${a}\"/></include><![CDATA[ < ]]><where><if test=\"a != null and (b == '中' or !c) and l[0] > 1 and @x.StringUtils@isBlank(a)\">and a = #{a}</if></where><trim prefix=\"（\" prefixOverrides=\"中|AND \" suffixOverrides=\"，|,\">中文，</trim><foreach collection=\"l\" item=\"i\">#{i}</foreach></select></mapper>";
    let cuts = |text: &str, check: &dyn Fn(&str)| {
        for (at, ch) in text.char_indices() {
            let (before, after) = (&text[..at], &text[at + ch.len_utf8()..]);
            for cut in [before, after, &format!("{before}中{after}")] {
                check(cut);
            }
        }
    };
    cuts(java, &|text| {
        for chain in analyze(text, "/a") {
            render(&chain, &HashMap::new(), &HashSet::new());
        }
    });
    cuts(logs, &|text| {
        let _ = parse_entries_detailed(text);
    });
    cuts(sql, &|text| {
        assert_eq!(uppercase_sql(text).len(), text.len());
        format_sql(text);
    });
    let params = json!({"a": "中", "b": "中", "c": 1, "l": [1, "二"]});
    cuts(xml, &|text| {
        crate::language::format_mapper(text);
        if let Some(mapper) = parse_mapper(text) {
            for statement in &mapper.statements {
                let _ = sketch(text, &mapper, statement);
                let _ = render_with_mapper(text, &mapper, statement, &params);
            }
        }
    });
}
