//! 面板后端的回归测试：Mapper 列表、权限、刷新。
use super::*;
use openidea_plugin::mock::MockHost;
use openidea_plugin::{ConnectedDataSource, Location, TextMatch, TextSearch};

/// 装好宿主：`root` 每个测试不同，快照缓存按它区分。
fn project(root: &str, files: &[(&str, &str)]) -> MockHost {
    let mock = MockHost::install();
    mock.set_project_root(Some(root));
    let mut matches = Vec::new();
    for (path, text) in files {
        let path = format!("{root}/{path}");
        mock.add_file(&path, text);
        if let Some(line) = text.lines().find(|line| line.contains("<mapper namespace")) {
            matches.push(TextMatch {
                location: Location {
                    path,
                    range: Default::default(),
                },
                line: line.to_owned(),
            });
        }
    }
    mock.on_search(move |_, _| {
        Ok(TextSearch {
            matches: matches.clone(),
            limit_hit: false,
        })
    });
    mock
}

fn names(snapshot: &Value) -> Vec<&str> {
    let mappers = snapshot["mappers"].as_array().unwrap();
    mappers
        .iter()
        .map(|m| m["simpleName"].as_str().unwrap())
        .collect()
}

#[test]
fn the_panel_lists_mappers_whatever_they_are_called() {
    let mock = project(
        "/named",
        &[
            (
                "src/a/OrderMapper.java",
                "package a;\npublic interface OrderMapper { void find(); }",
            ),
            (
                "src/a/UserDao.java",
                "package a;\npublic interface UserDao { void find(); }",
            ),
            (
                "src/a/StockAccess.java",
                "package a;\npublic interface StockAccess extends BaseMapper<Stock> { void find(); }",
            ),
            (
                "src/a/dao/Logs.java",
                "package a.dao;\npublic interface Logs { @Select(\"select 1\") int count(); }",
            ),
            (
                "res/User.xml",
                "<mapper namespace=\"a.UserDao\"><select id=\"find\">select 1</select></mapper>",
            ),
            (
                "res/Stock.xml",
                "<mapper namespace=\"a.StockAccess\"><select id=\"find\">select 1</select></mapper>",
            ),
        ],
    );
    let snapshot = build_snapshot(&mock.invocation(), true);
    assert_eq!(
        names(&snapshot),
        ["OrderMapper", "StockAccess", "UserDao", "Logs"]
    );
    assert_eq!(snapshot["xmlMappers"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["cut"], false);
}

/// `UserDao` 也可能是 JDBC 的接口：列进来会把每个方法都报成缺少 SQL。
#[test]
fn a_dao_without_any_sql_is_not_a_mapper_in_the_panel() {
    let mock = project(
        "/jdbc",
        &[
            (
                "src/a/UserDao.java",
                "package a;\npublic interface UserDao { void find(); }",
            ),
            (
                "src/a/dao/UserDaoImpl.java",
                "package a.dao;\npublic class UserDaoImpl implements UserDao { public void find() {} }",
            ),
            (
                "src/a/OrderDTOMapper.java",
                "package a;\nimport org.mapstruct.Mapper;\n@Mapper public interface OrderDTOMapper { OrderDTO map(Order o); }",
            ),
        ],
    );
    let snapshot = build_snapshot(&mock.invocation(), true);
    assert!(names(&snapshot).is_empty(), "{:?}", names(&snapshot));
    assert!(snapshot["issues"].as_array().unwrap().is_empty());
}

/// 检查结果里只该有真的问题：误报多了，真问题就看不见。
#[test]
fn the_panel_reports_only_methods_that_really_lack_sql() {
    let plus = "import com.baomidou.mybatisplus.core.mapper.BaseMapper;";
    let user = format!(
        "package a;\n{plus}\npublic interface UserMapper extends BaseMapper<User> {{\n  @Override int updateById(User u);\n  int mine();\n}}"
    );
    let parent = format!(
        "package a;\n{plus}\npublic interface PlusBaseMapper<T> extends BaseMapper<T> {{\n  int deleteAll();\n}}"
    );
    // 别的模块里的同名 Mapper，没有 XML 也没有自己的方法。
    let other =
        format!("package b;\n{plus}\npublic interface UserMapper extends BaseMapper<User> {{}}");
    let wrong =
        format!("package a;\n{plus}\npublic interface OrderMapper extends BaseMapper<Order> {{}}");
    let mock = project(
        "/real",
        &[
            ("m1/src/a/UserMapper.java", &user),
            ("m1/src/a/PlusBaseMapper.java", &parent),
            ("m2/src/b/UserMapper.java", &other),
            ("m1/src/a/OrderMapper.java", &wrong),
            (
                "m1/r/UserMapper.xml",
                "<mapper namespace=\"a.UserMapper\">\n</mapper>",
            ),
            (
                "m1/r/OrderMapper.xml",
                "<mapper namespace=\"typo.OrderMapper\">\n</mapper>",
            ),
        ],
    );
    let snapshot = build_snapshot(&mock.invocation(), true);
    let issues: Vec<_> = snapshot["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let path = i["path"].as_str().unwrap();
            let line = i["range"]["start"]["line"].as_u64().unwrap();
            (i["code"].as_str().unwrap(), &path["/real/".len()..], line)
        })
        .collect();
    assert_eq!(
        issues,
        [
            ("MB101", "m1/src/a/OrderMapper.java", 2),
            ("MB103", "m1/src/a/UserMapper.java", 4),
        ]
    );
}

#[test]
fn the_panel_says_when_the_list_is_cut() {
    let files: Vec<_> = (0..=MAX_MAPPERS)
        .map(|i| {
            (
                format!("src/a/T{i:03}Mapper.java"),
                format!("package a;\npublic interface T{i:03}Mapper {{ }}"),
            )
        })
        .collect();
    let borrowed: Vec<_> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let mock = project("/exact", &borrowed[..MAX_MAPPERS]);
    let snapshot = build_snapshot(&mock.invocation(), true);
    assert_eq!(names(&snapshot).len(), MAX_MAPPERS);
    assert_eq!(snapshot["cut"], false);

    let mock = project("/more", &borrowed);
    let snapshot = build_snapshot(&mock.invocation(), true);
    assert_eq!(names(&snapshot).len(), MAX_MAPPERS);
    assert_eq!(snapshot["cut"], true);
}

#[test]
fn the_refresh_command_gets_the_time_of_a_task() {
    let mock = project("/refresh", &[]);
    refresh_panel(&mock.invocation()).unwrap();
    assert_eq!(mock.tasks().len(), 1);
}

#[test]
fn the_status_tells_when_files_changed_after_the_snapshot() {
    let mock = project("/status", &[]);
    let ctx = mock.invocation();
    let snapshot = build_snapshot(&ctx, true);
    let status = |mock: &MockHost| handle_rpc("status", &json!({}), &mock.invocation()).unwrap();
    assert_eq!(status(&mock)["generation"], snapshot["generation"]);
    mock.bump_project_generation("/status");
    assert_ne!(status(&mock)["generation"], snapshot["generation"]);
}

#[test]
fn a_missing_permission_is_not_reported_as_no_data_source() {
    let source = ConnectedDataSource {
        source_id: "b".into(),
        name: "b".into(),
        driver: "mysql".into(),
        database: None,
    };
    let options = |capabilities: &[&str]| {
        let mock = project("/denied", &[]).with_capabilities(capabilities);
        mock.set_connected_data_sources("/denied", vec![source.clone()]);
        handle_rpc("codegenOptions", &json!({}), &mock.invocation())
    };
    let denied = options(&["project.read", "storage"]).unwrap_err();
    // 页面按这句话找出缺的是哪一项权限。
    assert_eq!(
        denied.to_string(),
        "permission denied: database.schema is not granted"
    );
    let granted = options(&["project.read", "storage", "database.schema"]).unwrap();
    assert_eq!(granted["sources"][0]["connected"], true);
}

/// 宿主一条消息最多 8 MB：语句的内容放在快照里，几百个 Mapper 就发不出去了。
#[test]
fn the_snapshot_of_a_big_project_fits_into_one_message() {
    let body = "select id, order_no, user_id, status, remark from t_order where id = #{id}\n";
    let body = body.repeat(16);
    let list = |line: &dyn Fn(usize) -> String| (0..15).map(line).collect::<String>();
    let methods = list(&|m| format!("List<Row> find{m}(Long id);\n"));
    let statements = list(&|m| format!("<select id=\"find{m}\">{body}</select>\n"));
    let files: Vec<_> = (0..MAX_MAPPERS)
        .flat_map(|i| {
            [
                (
                    format!("src/a/T{i:03}Mapper.java"),
                    format!("package a;\npublic interface T{i:03}Mapper {{\n{methods}}}"),
                ),
                (
                    format!("res/T{i:03}Mapper.xml"),
                    format!("<mapper namespace=\"a.T{i:03}Mapper\">\n{statements}</mapper>"),
                ),
            ]
        })
        .collect();
    let borrowed: Vec<_> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let mock = project("/big", &borrowed);
    let ctx = mock.invocation();
    let snapshot = build_snapshot(&ctx, true);
    assert_eq!(
        snapshot["xmlMappers"].as_array().unwrap().len(),
        MAX_MAPPERS
    );
    let size = snapshot.to_string().len();
    assert!(size < 8 << 20, "{size}");
    // 看哪条，读哪条。
    let ask = json!({"path": "/big/res/T007Mapper.xml", "id": "find3"});
    let reply = handle_rpc("statementText", &ask, &ctx).unwrap();
    assert_eq!(reply["text"], body.trim());
}

/// 发不出去时页面要知道原因，不能一直等。
#[test]
fn a_message_the_host_refuses_is_replaced_by_the_reason() {
    let sent = RefCell::new(Vec::new());
    let send = |text: &str| {
        if text.len() > 1_000 {
            return Err(Error::Invalid("messages are limited".into()));
        }
        let message: Value = serde_json::from_str(text).unwrap();
        sent.borrow_mut().push(message);
        Ok(())
    };
    let big = "x".repeat(2_000);
    for message in [
        json!({"op": "init", "snapshot": big}),
        json!({"op": "rpc-result", "id": 7, "ok": true, "data": big}),
        json!({"op": "rpc-result", "id": 8, "ok": true, "data": 1}),
    ] {
        post_with(&message, send);
    }
    let sent = sent.into_inner();
    let refused = |at: usize| {
        let error = sent[at]["error"].as_str().unwrap();
        sent[at]["ok"] == false && error.contains("显示不下")
    };
    assert!(sent[0]["op"] == "init" && refused(0), "{sent:?}");
    assert!(sent[1]["id"] == 7 && refused(1), "{sent:?}");
    assert!(sent[2]["ok"] == true && sent[2]["data"] == 1, "{sent:?}");
}
