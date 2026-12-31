use crate::panel::bridge::{PanelView, handle_rpc};
use crate::panel::codegen::codegen_options;
use crate::panel::mappers::build_snapshot;
use openidea_plugin::mock::MockHost;
use openidea_plugin::views::{ViewEvent, Views};
use serde_json::Value;
use serde_json::json;

fn rpc(mock: &MockHost, id: u64, method: &str, params: Value) -> Value {
    let mut view = PanelView;
    let event = ViewEvent::Message(
        json!({"op": "rpc", "id": id, "method": method, "params": params}).to_string(),
    );
    let ctx = mock.invocation();
    view.handle("mybatis", event, &ctx).unwrap();
    let messages = mock.view_messages();
    let last = messages
        .iter()
        .rev()
        .find(|(name, _)| name == "mybatis")
        .expect("应回写 RPC 结果");
    let parsed: Value = serde_json::from_str(&last.1).unwrap();
    assert_eq!(parsed["ok"], true, "RPC {method} 失败: {parsed}");
    parsed["data"].clone()
}

#[test]
fn wrapper_rpc_returns_chains_and_renders_with_toggles() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/src/main/java/com/example/validate/UserAccount.java",
        r#"package com.example.validate;

import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableName;

@TableName("user_account")
public class UserAccount {
    @TableId("id")
    private Long id;
    @TableField("user_id")
    private String userId;
    private String username;
    @TableField("real_name")
    private String realName;
    private String role;
    @TableField("user_type")
    private String userType;
}
"#,
    );
    let service = r#"package com.example.validate;

import com.baomidou.mybatisplus.core.conditions.query.LambdaQueryWrapper;
import com.baomidou.mybatisplus.core.toolkit.Wrappers;

public class UserQueryService {
    public void list(String username, boolean onlyAdmin) {
        LambdaQueryWrapper<UserAccount> wrapper = Wrappers.lambdaQuery();
        wrapper.select(UserAccount::getId, UserAccount::getUserId, UserAccount::getUsername,
                       UserAccount::getRealName, UserAccount::getRole, UserAccount::getUserType)
               .eq(onlyAdmin, UserAccount::getRole, "ADMIN")
               .like(StringUtils.isNotBlank(username), UserAccount::getUsername, username)
               .orderByAsc(UserAccount::getId)
               .last("LIMIT 10");
        userMapper.selectList(wrapper);
    }
}
"#;
    mock.open_editor(
        "/project/src/main/java/com/example/validate/UserQueryService.java",
        "java",
        service,
        &[],
    );
    let analysis = rpc(&mock, 1, "wrapperChains", json!({}));
    let chains = analysis["chains"].as_array().unwrap();
    assert_eq!(chains.len(), 1);
    let chain = &chains[0];
    assert_eq!(chain["entity"], "UserAccount");
    assert_eq!(chain["kind"], "select");
    assert_eq!(chain["toggles"].as_array().unwrap().len(), 2);
    let rendered = rpc(
        &mock,
        2,
        "renderWrapper",
        json!({"chain": chain, "disabled": []}),
    );
    let sql = rendered["sql"].as_str().unwrap();
    assert!(
        sql.starts_with(
            "SELECT id, user_id, username, real_name, role, user_type\nFROM user_account"
        ),
        "SQL: {sql}"
    );
    assert!(sql.contains("role = ?"));
    assert!(sql.contains("username LIKE ?"));
    assert!(sql.ends_with("ORDER BY id ASC\nLIMIT 10"));
    assert_eq!(rendered["params"].as_array().unwrap().len(), 2);

    let toggles: Vec<String> = chain["toggles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect();
    let disabled = rpc(
        &mock,
        3,
        "renderWrapper",
        json!({"chain": chain, "disabled": toggles}),
    );
    let sql = disabled["sql"].as_str().unwrap();
    assert!(!sql.contains("WHERE"), "关闭所有开关后不应有条件: {sql}");
}

#[test]
fn sql_log_rpc_reports_errors_and_formats() {
    let mock = MockHost::install();
    let log = concat!(
        "Hibernate: select * from t_order where id = ? and status = ?\n",
        "binding parameter [1] as [BIGINT] - [42]\n",
        "binding parameter [2] as [VARCHAR] - [PAID]\n",
        "==>  Preparing: UPDATE t_order SET status = ? WHERE id = ?\n",
        "==> Parameters: only_one(String)\n",
    );
    let result = rpc(
        &mock,
        1,
        "convertSqlLog",
        json!({"log": log, "ignoredTables": ""}),
    );
    assert_eq!(result["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["entries"][0]["executableSql"],
        "select * from t_order where id = 42 and status = 'PAID'"
    );
    assert_eq!(result["entries"][0]["format"], "hibernate");
    let errors = result["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].as_str().unwrap().contains("第 2 条"));
}

#[test]
fn running_sql_from_the_panel_refuses_writes() {
    let mock = MockHost::install();
    let root = mock.invocation().project().unwrap().root().unwrap();
    mock.set_connected_data_sources(
        &root,
        vec![openidea_plugin::ConnectedDataSource {
            source_id: "b".into(),
            name: "b".into(),
            driver: "postgres".into(),
            database: None,
        }],
    );
    mock.set_database_query_result(&root, "b", "select 1", Default::default());
    let run = |sql: &str| {
        let params = json!({"sourceId": "b", "sql": sql});
        handle_rpc("executeSql", &params, &mock.invocation())
    };
    for sql in [
        "delete from t where id = 1",
        "UPDATE t SET a = 1",
        "select 1; delete from t",
        "with x as (delete from t returning *) select * from x",
    ] {
        let error = run(sql).unwrap_err().to_string();
        assert!(!error.contains("denied"), "{sql}: {error}");
    }
    assert!(run("select 1").is_ok());
}

#[test]
fn codegen_lists_sources_of_the_project_configuration() {
    let mock = MockHost::install();
    // 若依的写法：url 在 druid.master 下面，slave 是空的。
    let yml = |db: &str| {
        format!(
            "spring:\n  datasource:\n    type: com.alibaba.druid.pool.DruidDataSource\n    druid:\n      master:\n        url: jdbc:mysql://localhost:3306/{db}?useSSL=false\n        username: demo\n      slave:\n        enabled: false\n        url:\n"
        )
    };
    mock.add_file(
        "ruoyi-admin/src/main/resources/application-dev.yml",
        &yml("shop-dev"),
    );
    mock.add_file(
        "ruoyi-admin/src/main/resources/application-prod.yml",
        &yml("shop"),
    );
    let options = codegen_options(&mock.invocation()).unwrap();
    let sources = options["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1, "生产配置不列出：{sources:?}");
    assert_eq!(sources[0]["driver"], "mysql");
    assert_eq!(sources[0]["connected"], false);
    let name = sources[0]["name"].as_str().unwrap();
    assert!(
        name.starts_with("MyBatisX / ") && name.contains("application-dev.yml"),
        "{name}"
    );
}

#[test]
fn issue_ranges_are_exact_next_to_chinese_text() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/issues"));
    mock.add_file(
        "/issues/a/UserMapper.java",
        "package a;\npublic interface UserMapper { void find(); }",
    );
    let xml = "<mapper namespace=\"a.UserMapper\">\n<select id=\"find\">\n select 1 -- 之后按后台排序\n order by ${sort} -- 排序后\n</select></mapper>";
    mock.add_file("/issues/r/User.xml", xml);
    mock.on_search(|_, _| {
        Ok(openidea_plugin::TextSearch {
            matches: vec![openidea_plugin::TextMatch {
                location: openidea_plugin::Location {
                    path: "/issues/r/User.xml".into(),
                    range: Default::default(),
                },
                line: r#"<mapper namespace="a.UserMapper">"#.into(),
            }],
            limit_hit: false,
        })
    });
    let snapshot = crate::panel::mappers::full_snapshot(&mock.invocation());
    let issue = snapshot["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["code"] == "MB105")
        .unwrap();
    assert_eq!(issue["range"]["start"], json!({"line": 3, "character": 10}));
    assert_eq!(issue["range"]["end"], json!({"line": 3, "character": 17}));
}

#[test]
fn snapshot_lists_mapper_statements_and_is_stable() {
    let mock = MockHost::install();
    mock.on_search(|_, _| {
        Ok(openidea_plugin::TextSearch {
            matches: vec![openidea_plugin::TextMatch {
                location: openidea_plugin::Location {
                    path: "src/main/resources/mapper/UserMapper.xml".into(),
                    range: Default::default(),
                },
                line: r#"<mapper namespace="example.UserMapper">"#.into(),
            }],
            limit_hit: false,
        })
    });
    mock.add_file(
        "src/main/java/example/UserMapper.java",
        "package example; @Mapper interface UserMapper { void find(); }",
    );
    mock.add_file(
        "src/main/resources/mapper/UserMapper.xml",
        "<mapper namespace=\"example.UserMapper\"><select id=\"find\">select 1</select></mapper>",
    );
    let ctx = mock.invocation();
    let snapshot = build_snapshot(&ctx, false);
    assert_eq!(snapshot["list"].as_array().unwrap().len(), 1);
    let again = build_snapshot(&ctx, false);
    assert_eq!(snapshot, again, "同一 generation 应复用缓存结果");
    let refreshed = build_snapshot(&ctx, true);
    assert_eq!(refreshed["list"].as_array().unwrap().len(), 1);
    let whole = crate::panel::mappers::full_snapshot(&ctx);
    assert_eq!(whole["xmlMappers"][0]["statements"][0]["id"], "find");
}
