use crate::config::connect::{
    SourceHost, connect_config, is_empty_sources_table_error, match_connected_source,
};
use crate::config::discover::{SqlConfig, parse_config, source_id_prefix};
use crate::config::test_support::DEV_YML;
use crate::config::test_support::RESOURCES;
use crate::config::test_support::{DYNAMIC, FakeHost, found, postgres};
use crate::sql::run::execute_pending;
use crate::sql::run::prepare;
use openidea_plugin::mock::MockHost;
use openidea_plugin::{ConnectedDataSource, Error, PluginDataSource};
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeSet;

#[test]
fn recognizes_empty_sources_table_error() {
    let error = Error::Invalid("plugin sources require [[data-source]] tables".into());
    assert!(is_empty_sources_table_error(&error));
    assert!(!is_empty_sources_table_error(&Error::Invalid(
        "other error".into()
    )));
}

#[test]
fn does_not_fallback_to_unrelated_user_data_source() {
    let config = parse_config(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
    )
    .unwrap();
    let unrelated_prod = ConnectedDataSource {
        source_id: "user-prod".into(),
        name: "prod-readonly".into(),
        driver: "mysql".into(),
        database: Some("app".into()),
    };
    assert_eq!(
        match_connected_source(&[], &[unrelated_prod], &config),
        None
    );

    let same_name_without_prefix = ConnectedDataSource {
        source_id: "user-same-name".into(),
        name: "application-dev.yml".into(),
        driver: "mysql".into(),
        database: Some("app".into()),
    };
    assert_eq!(
        match_connected_source(&[], &[same_name_without_prefix], &config),
        None
    );

    let already_connected = ConnectedDataSource {
        source_id: "plugin-existing".into(),
        name: config.source.name.clone(),
        driver: "mysql".into(),
        database: Some("app".into()),
    };
    assert_eq!(
        match_connected_source(
            std::slice::from_ref(&already_connected),
            std::slice::from_ref(&already_connected),
            &config,
        ),
        None
    );
}

#[test]
fn matches_connected_source_by_name_and_driver_case_insensitively() {
    let config = parse_config(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:sqlserver://127.0.0.1:1433;databaseName=app\n",
    )
    .unwrap();
    let connected = ConnectedDataSource {
        source_id: "host-id-1".into(),
        name: config.source.name.clone(),
        driver: "sqlserver".into(),
        database: Some("app".into()),
    };
    assert_eq!(
        match_connected_source(&[], std::slice::from_ref(&connected), &config).as_deref(),
        Some("host-id-1")
    );
    let duplicate = ConnectedDataSource {
        source_id: "host-id-2".into(),
        ..connected.clone()
    };
    assert_eq!(
        match_connected_source(&[], &[connected, duplicate], &config),
        None
    );
}

#[test]
fn a_changed_endpoint_never_receives_the_saved_password() {
    for password_line in [
        "",
        "    password: ''\n",
        "    password: ${MYBATISX_TEST_UNSET_PASSWORD}\n",
    ] {
        let host = FakeHost::default();
        connect_config(&host, &postgres("a.test", "    password: secret-a\n")).unwrap();
        connect_config(&host, &postgres("b.test", password_line)).unwrap();
        assert_eq!(
            *host.logins.borrow(),
            [
                ("a.test".to_owned(), Some("secret-a".to_owned())),
                ("b.test".to_owned(), None),
            ],
            "{password_line:?}"
        );
        // A 的数据源和密码也不留着。
        assert_eq!(host.sources.borrow().len(), 1);
        assert!(host.passwords.borrow().is_empty());
    }
}

#[test]
fn the_same_target_keeps_a_password_typed_in_the_ide() {
    let host = FakeHost::default();
    let config = postgres("a.test", "");
    connect_config(&host, &config).unwrap();
    host.set_credential(&config.source.id, "typed").unwrap();
    connect_config(&host, &postgres("a.test", "")).unwrap();
    assert_eq!(
        host.logins.borrow().last(),
        Some(&("a.test".to_owned(), Some("typed".to_owned())))
    );
}

#[test]
fn a_password_typed_in_the_ide_survives_until_the_one_in_the_file_changes() {
    let host = FakeHost::default();
    let login = |password: &str| {
        let config = postgres("a.test", &format!("    password: {password}\n"));
        connect_config(&host, &config).unwrap();
        host.logins.borrow().last().unwrap().1.clone().unwrap()
    };
    assert_eq!(login("old"), "old");
    // 登录被拒绝时 IDE 会问，用户填的存在宿主里。
    for password in host.passwords.borrow_mut().values_mut() {
        *password = "typed".to_owned();
    }
    assert_eq!(login("old"), "typed");
    assert_eq!(login("new"), "new");
    // 用户在 Database 窗口删掉了数据源：密码跟着没了，要重新存。
    host.sources.borrow_mut().clear();
    host.passwords.borrow_mut().clear();
    assert_eq!(login("new"), "new");
}

#[test]
fn a_statement_runs_on_the_connection_that_is_already_open() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/M.xml",
        "<mapper namespace=\"a.M\"><select id=\"q\">select 1</select></mapper>",
    );
    mock.add_file(
        &format!("/project/{DEV_YML}"),
        "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n    password: S3cret\n",
    );
    let ctx = mock.invocation();
    let project = ctx.project().unwrap();
    let pending = prepare(&ctx, "/project/M.xml", "q").unwrap();
    let config = &pending.configs[0];
    let id = &config.source.id;
    project.upsert_data_source(&config.source).unwrap();
    SourceHost::set_credential(&project, id, "S3cret").unwrap();
    let storage = format!("{:?}", mock.storage());
    assert!(!storage.contains("S3cret"), "{storage}");

    mock.set_connected_data_sources(
        "/project",
        vec![ConnectedDataSource {
            source_id: "host-id".into(),
            name: config.source.name.clone(),
            driver: "mysql".into(),
            database: Some("app".into()),
        }],
    );
    mock.set_database_query_result("/project", "host-id", "select 1", Default::default());
    let run = |host: &str| {
        let table = format!(
            "[[data-source]]\nid = \"host-id\"\nhost = \"{host}\"\nport = 3306\ndatabase = \"app\"\nurl = \"\"\npluginSourceId = \"{id}\"\n\n[data-source.options]\nhost = \"no\"\n"
        );
        mock.add_file(".openidea/data-sources.toml", &table);
        execute_pending(&ctx, &pending, &config.key(), &json!({})).is_ok()
    };
    assert!(run("db"));
    // 用户在 IDE 里把它改到了别的服务器，和弹窗里显示的不是一个库。
    assert!(!run("other"));
    // 别的项目里同一个 id 不能当成已经存过密码。
    assert!(SourceHost::gave_credential(&project, id, "S3cret"));
    assert!(!SourceHost::gave_credential(&project, id, "changed"));
    mock.set_project_root(Some("/another"));
    let another = mock.invocation().project().unwrap();
    assert!(!SourceHost::gave_credential(&another, id, "S3cret"));
}

#[test]
fn named_sources_have_their_own_ids_and_never_share_a_password() {
    let configs = found(
        "/project",
        &[(&format!("{RESOURCES}/application-dev.yml"), DYNAMIC)],
    );
    let [master, archive, slave] = configs.as_slice() else {
        panic!("{configs:?}");
    };
    // 主数据源的 id 和以前一样，IDE 里存的密码不用重新填。
    let path = format!("{RESOURCES}/application-dev.yml");
    assert!(master.source.id.starts_with(&source_id_prefix(&path)));
    assert_eq!(master.password.as_deref(), Some("shared-secret"));
    assert_eq!(archive.password, None);
    assert_eq!(archive.source.user, None);
    assert_eq!(slave.source.user.as_deref(), Some("reader"));

    // 连接其中一个，不会把同一个文件里的别的数据源当成旧的删掉。
    let host = FakeHost::default();
    for config in [master, slave, archive] {
        connect_config(&host, config).unwrap();
    }
    assert_eq!(host.sources.borrow().len(), 3);
    assert_eq!(host.passwords.borrow().len(), 2);

    let keys: BTreeSet<_> = configs.iter().map(SqlConfig::key).collect();
    assert_eq!(keys.len(), 3);
    assert!(keys.contains(&format!("/project/{path}")));
}

#[test]
fn a_refused_login_is_not_repeated() {
    /// 拒绝登录，或者连上了却认不出是哪个连接。
    struct Failing {
        refuses: bool,
        logins: RefCell<u32>,
    }
    impl SourceHost for Failing {
        fn owned_sources(&self) -> Result<Vec<String>, Error> {
            Ok(vec![])
        }
        fn upsert(&self, _: &SqlConfig) -> Result<(), Error> {
            Ok(())
        }
        fn remove(&self, _: &str) -> Result<(), Error> {
            Ok(())
        }
        fn set_credential(&self, _: &str, _: &str) -> Result<(), Error> {
            Ok(())
        }
        fn gave_credential(&self, _: &str, _: &str) -> bool {
            false
        }
        fn live(&self, _: &PluginDataSource) -> Result<Option<String>, Error> {
            Ok(None)
        }
        fn connect(&self, _: &str) -> Result<(), Error> {
            *self.logins.borrow_mut() += 1;
            if self.refuses {
                return Err(Error::Invalid("Access denied".into()));
            }
            Ok(())
        }
        fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
            Ok(vec![])
        }
    }
    let logins = |refuses: bool| {
        let host = Failing {
            refuses,
            logins: RefCell::default(),
        };
        let error = connect_config(&host, &postgres("db", "")).unwrap_err();
        assert_eq!(error.to_string().contains("Access denied"), refuses);
        host.logins.into_inner()
    };
    assert_eq!(logins(true), 1);
    assert_eq!(logins(false), 2);
}
