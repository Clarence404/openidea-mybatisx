//! 面板后端的回归测试：Mapper 列表、权限、刷新。
use crate::panel::bridge::handle_rpc;
use crate::panel::bridge::post_with;
use crate::panel::bridge::refresh_panel;
use crate::panel::mappers::build_snapshot;
use openidea_plugin::Error;
use openidea_plugin::mock::MockHost;
use openidea_plugin::{ConnectedDataSource, Location, TextMatch, TextSearch};
use serde_json::Value;
use serde_json::json;
use std::cell::RefCell;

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
    let snapshot = crate::panel::mappers::full_snapshot(&mock.invocation());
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
    let snapshot = crate::panel::mappers::full_snapshot(&mock.invocation());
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
    let snapshot = crate::panel::mappers::full_snapshot(&mock.invocation());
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

/// 以前最多列 500 个；一次全读完又会让编辑器等着。
#[test]
fn a_project_with_many_mappers_is_listed_whole_and_read_in_batches() {
    let files: Vec<_> = (0..1_200)
        .map(|i| {
            (
                format!("src/a/T{i:04}Mapper.java"),
                format!("package a;\npublic interface T{i:04}Mapper {{ int find(); }}"),
            )
        })
        .collect();
    let borrowed: Vec<_> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let mock = project("/many", &borrowed);
    let ctx = mock.invocation();
    let snapshot = build_snapshot(&ctx, true);
    let list = snapshot["list"].as_array().unwrap();
    assert_eq!((list.len(), &snapshot["cut"]), (1_200, &json!(false)));
    assert_eq!(list[7]["fqn"], "a.T0007Mapper");
    let mut paths: Vec<_> = list.iter().map(|item| &item["path"]).collect();
    let mut read = 0;
    while !paths.is_empty() {
        let reply = handle_rpc("readMappers", &json!({"paths": paths}), &ctx).unwrap();
        let items = reply["items"].as_array().unwrap();
        assert!(!items.is_empty(), "每批至少读一个，否则页面会一直要");
        assert!(items.iter().all(|item| item["issues"] == 1));
        read += items.len();
        paths.drain(..items.len());
    }
    assert_eq!(read, 1_200);
}

/// 名单出来以后文件可能被删；`XxxDao` 要读过才知道是不是 Mapper。
#[test]
fn what_turns_out_not_to_be_a_mapper_is_answered_with_null() {
    let mock = project(
        "/later",
        &[
            (
                "src/a/UserDao.java",
                "package a;\npublic interface UserDao { void find(); }",
            ),
            (
                "src/a/UserMapper.java",
                "package a;\npublic interface UserMapper { void find(); }",
            ),
        ],
    );
    let ctx = mock.invocation();
    let snapshot = build_snapshot(&ctx, true);
    let sure = |at: usize| snapshot["list"][at]["sure"].as_bool().unwrap();
    assert_eq!((sure(0), sure(1)), (false, true));
    let paths = json!({"paths": ["/later/src/a/UserDao.java", "/later/gone/XMapper.java", "/later/src/a/UserMapper.java"]});
    let reply = handle_rpc("readMappers", &paths, &ctx).unwrap();
    assert!(reply["items"][0].is_null() && reply["items"][1].is_null());
    assert_eq!(reply["items"][2]["fqn"], "a.UserMapper");
}

/// 编辑时项目一直在变：再读到的要是新内容，名单不用重来。
#[test]
fn a_mapper_changed_after_the_list_is_read_as_it_is_now() {
    let path = "/edit/src/a/UserMapper.java";
    let mock = project(
        "/edit",
        &[(
            "src/a/UserMapper.java",
            "package a;\npublic interface UserMapper { void find(); }",
        )],
    );
    let ctx = mock.invocation();
    build_snapshot(&ctx, true);
    let methods = || {
        let reply = handle_rpc("readMappers", &json!({"paths": [path]}), &ctx).unwrap();
        reply["items"][0]["methods"].clone()
    };
    assert_eq!(methods(), json!(["find"]));
    mock.add_file(
        path,
        "package a;\npublic interface UserMapper { void find(); void drop(); }",
    );
    mock.bump_project_generation("/edit");
    assert_eq!(methods(), json!(["find", "drop"]));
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
    let files: Vec<_> = (0..500)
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
    let list = snapshot["list"].as_array().unwrap();
    let paths: Vec<_> = list.iter().map(|item| &item["path"]).collect();
    let read = handle_rpc("readMappers", &json!({"paths": paths}), &ctx).unwrap();
    // 每个 Mapper 几百字节，几万个也放得下。
    let size = snapshot.to_string().len() / paths.len();
    assert!(size < 200, "{size}");
    let items = read["items"].as_array().unwrap();
    let size = read.to_string().len() / items.len();
    assert!(size < 1_500, "{size}");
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
