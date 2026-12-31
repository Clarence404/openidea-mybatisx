use crate::sql::wrapper::analyze::analyze;
use crate::sql::wrapper::chain::Chain;
use crate::sql::wrapper::entity::EntityInfo;
use crate::sql::wrapper::render::render;
use std::collections::HashMap;
use std::collections::HashSet;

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
