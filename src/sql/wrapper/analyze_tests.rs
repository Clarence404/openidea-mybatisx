use crate::sql::wrapper::analyze::analyze;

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
