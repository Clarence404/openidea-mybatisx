use crate::config::connect::SourceHost;
use crate::config::connect::connect_config;
use crate::config::discover::config_file_name;
use crate::config::discover::discover_configs;
use crate::config::discover::{disambiguate_source_names, parse_config, source_id_prefix};
use crate::config::entries::expand_placeholders;
use crate::config::profile::profile_expression_contains_production;
use crate::config::test_support::FakeHost;
use crate::config::test_support::{
    DEV_YML, DYNAMIC, RESOURCES, SOME_SOURCE, found, hosts, logins, postgres, sources,
};
use openidea_plugin::ConnectedDataSource;
use openidea_plugin::mock::MockHost;
use std::collections::{BTreeMap, BTreeSet};

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(name, host)| ((*name).to_owned(), (*host).to_owned()))
        .collect()
}

#[test]
fn parses_oracle_and_sqlite_spring_configs() {
    let oracle = parse_config(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:oracle:thin:@//ora.dev:1521/orclpdb?connectTimeout=5000\n    username: app\n",
    )
    .unwrap();
    assert_eq!(oracle.source.driver, "oracle");
    assert_eq!(oracle.source.host.as_deref(), Some("ora.dev"));
    assert_eq!(oracle.source.port, Some(1521));
    assert_eq!(oracle.source.database.as_deref(), Some("orclpdb"));
    assert_eq!(oracle.source.user.as_deref(), Some("app"));
    // JDBC 专有参数不能透传给原生驱动，宿主会把它们当会话变量执行。
    assert!(oracle.source.options.is_empty());

    let sqlite = parse_config(
        "src/main/resources/application-local.properties",
        "spring.datasource.url=jdbc:sqlite:/tmp/local.db?mode=ro\n",
    )
    .unwrap();
    assert_eq!(sqlite.source.driver, "sqlite");
    assert_eq!(sqlite.source.host, None);
    assert_eq!(sqlite.source.port, None);
    assert_eq!(sqlite.source.database.as_deref(), Some("/tmp/local.db"));
    assert_eq!(sqlite.source.options, vec![("mode".into(), "ro".into())]);
}

#[test]
fn extracts_config_file_name_from_unix_and_windows_paths() {
    assert_eq!(
        config_file_name("/Users/dev/project/src/main/resources/application-dev.yml"),
        "application-dev.yml"
    );
    assert_eq!(
        config_file_name(r"C:\repo\resources\application-local.properties"),
        "application-local.properties"
    );
}

#[test]
fn disambiguates_duplicate_config_names_across_modules() {
    let mut configs = vec![
        parse_config(
            "module-a/src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_a\n",
        )
        .unwrap(),
        parse_config(
            "module-b/src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_b\n",
        )
        .unwrap(),
        parse_config(
            "src/main/resources/application-local.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app_local\n",
        )
        .unwrap(),
    ];
    disambiguate_source_names(&mut configs);
    assert_eq!(
        configs[0].source.name,
        "MyBatisX / module-a/application-dev.yml"
    );
    assert_eq!(
        configs[1].source.name,
        "MyBatisX / module-b/application-dev.yml"
    );
    assert_eq!(configs[2].source.name, "MyBatisX / application-local.yml");
}

#[test]
fn filters_production_profiles_without_false_positives() {
    let base = "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n";
    for path in [
        "src/main/resources/application-prod.yml",
        "src/main/resources/application-prd.yml",
        "src/main/resources/application-release.yml",
        "src/main/resources/application-uat.yml",
        "prod/application.yml",
    ] {
        assert!(parse_config(path, base).is_none(), "should exclude {path}");
    }
    assert!(
        parse_config(
            "src/main/resources/application.yml",
            "spring:\n  profiles:\n    active: prod\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
        )
        .is_none()
    );
    assert!(
        parse_config(
            "src/main/resources/application.yml",
            "spring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
        )
        .is_none()
    );
    assert!(
        parse_config(
            "product-service/src/main/resources/application-dev.yml",
            base,
        )
        .is_some()
    );
    assert!(parse_config("src/main/resources/application-product-service.yml", base,).is_some());
    assert!(
        parse_config(
            "src/main/resources/application.yml",
            "spring:\n  config:\n    activate:\n      on-profile: '!prod'\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
        )
        .is_some()
    );
    assert!(profile_expression_contains_production("prod"));
    assert!(profile_expression_contains_production("pre-prod,dev"));
    assert!(profile_expression_contains_production("release"));
    assert!(profile_expression_contains_production("uat"));
    assert!(!profile_expression_contains_production("product-service"));
    assert!(!profile_expression_contains_production("!prod"));
}

#[test]
fn handles_yaml_quoted_values_and_comments() {
    let config = parse_config(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app?useSSL=false # comment\n    username: 'dev#user'\n    password: \"p#ss\\\"word\"\n",
    )
    .unwrap();
    assert_eq!(config.source.database.as_deref(), Some("app"));
    assert_eq!(config.source.user.as_deref(), Some("dev#user"));
    assert_eq!(config.password.as_deref(), Some("p#ss\"word"));
    assert!(config.source.options.is_empty());
}

#[test]
fn expands_placeholders_and_rejects_unresolved_values() {
    let none = BTreeMap::new();
    assert_eq!(
        expand_placeholders(
            "jdbc:mysql://${DB_HOST:127.0.0.1}:${DB_PORT:3306}/${DB_NAME:app}",
            &none
        )
        .unwrap(),
        "jdbc:mysql://127.0.0.1:3306/app"
    );
    assert_eq!(
        expand_placeholders("${A:${B:fallback}}", &none).unwrap(),
        "fallback"
    );
    assert_eq!(
        expand_placeholders("${DB_HOST}", &none).unwrap_err(),
        "DB_HOST"
    );
    assert!(
        parse_config(
            "src/main/resources/application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST}/app\n",
        )
        .is_none()
    );
    let config = parse_config(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:${DB_PORT:3306}/${DB_NAME:app}\n    username: ${DB_USER:dev}\n    password: ${DB_PASSWORD:secret}\n",
    )
    .unwrap();
    assert_eq!(config.source.host.as_deref(), Some("127.0.0.1"));
    assert_eq!(config.source.user.as_deref(), Some("dev"));
    assert_eq!(config.password.as_deref(), Some("secret"));
}

#[test]
fn parses_multi_document_yaml_profiles() {
    let prod_document = "spring:\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n---\nspring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://prod:3306/prod\n";
    assert!(parse_config("src/main/resources/application.yml", prod_document).is_none());

    let active_dev = "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://base:3306/base\n---\nspring:\n  config:\n    activate:\n      on-profile: dev\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n";
    let config = parse_config("src/main/resources/application.yml", active_dev).unwrap();
    assert_eq!(config.source.host.as_deref(), Some("dev"));
    assert_eq!(config.source.database.as_deref(), Some("dev"));

    let profile_file = "spring:\n  datasource:\n    url: jdbc:mysql://base:3306/base\n---\nspring:\n  config:\n    activate:\n      on-profile: dev\n  datasource:\n    url: jdbc:mysql://dev:3306/dev\n";
    let config = parse_config("src/main/resources/application-dev.yml", profile_file).unwrap();
    assert_eq!(config.source.host.as_deref(), Some("dev"));
}

#[test]
fn every_part_of_the_connection_target_gets_its_own_source_id() {
    let id = |url: &str, user: &str| {
        let text = format!("spring:\n  datasource:\n    url: {url}\n    username: {user}\n");
        parse_config(DEV_YML, &text).unwrap().source.id
    };
    let targets = [
        ("jdbc:postgresql://a.test:5432/app", "dev"),
        ("jdbc:mysql://a.test:5432/app", "dev"),
        ("jdbc:postgresql://b.test:5432/app", "dev"),
        ("jdbc:postgresql://a.test:5433/app", "dev"),
        ("jdbc:postgresql://a.test:5432/other", "dev"),
        ("jdbc:postgresql://a.test:5432/app", "admin"),
        ("jdbc:postgresql://a.test:5432/app?sslmode=require", "dev"),
        ("jdbc:postgresql://a.test:5432/app?sslmode=disable", "dev"),
    ];
    let ids: BTreeSet<_> = targets.iter().map(|(url, user)| id(url, user)).collect();
    assert_eq!(ids.len(), targets.len());
    assert!(ids.iter().all(|id| id.len() <= 128));
}

#[test]
fn connecting_removes_the_source_of_an_earlier_version_and_no_other() {
    let host = FakeHost::default();
    let config = postgres("b.test", "");
    let other = parse_config(
        "other/src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:postgresql://c.test:5432/app\n    password: secret-c\n",
    )
    .unwrap();
    connect_config(&host, &other).unwrap();
    // 0.3.9 及以前的 id 只由路径决定。
    let mut old = postgres("a.test", "");
    old.source.id = source_id_prefix(DEV_YML);
    host.upsert(&old).unwrap();
    host.set_credential(&old.source.id, "secret-a").unwrap();

    connect_config(&host, &config).unwrap();
    assert_eq!(
        host.logins.borrow().last(),
        Some(&("b.test".to_owned(), None))
    );
    assert!(!host.sources.borrow().contains_key(&old.source.id));
    assert_eq!(
        host.passwords.borrow().keys().collect::<Vec<_>>(),
        [&other.source.id]
    );
}

#[test]
fn production_directories_are_judged_inside_the_project() {
    let dev = |dir: &str| format!("{dir}/application-dev.yml");
    for root in [
        "/work/release/app",
        "/work/uat/app",
        "/build/app",
        "/out/app-prod",
    ] {
        let configs = found(root, &[(&dev(RESOURCES), SOME_SOURCE)]);
        assert_eq!(configs.len(), 1, "{root}");
    }
    // `online` 是模块名时可以用，是配置目录名时不行。
    let offered = |dir: &str| !found("/project", &[(&dev(dir), SOME_SOURCE)]).is_empty();
    assert!(offered("online/src/main/resources"));
    assert!(!offered("app/src/main/resources/online"));
    assert!(!offered("app/config/prod1"));
    assert!(!offered("deploy-prod/src/main/resources"));
    // 模块在 `src` 前面，后面的都是环境；没有 `src` 的是部署用的目录。
    for dir in [
        "app/src/main/resources-online",
        "app/src/main/resources_live",
        "src/main/resources-pre",
        "src/main/online",
        // 每个环境一个工程：放配置的目录里，`src` 前面的也是环境。
        "envs/online/src/main/resources",
        "config/pre/app/src/main/resources",
        "deploy/online",
        "deploy/online-hz",
        "docker/live",
        "k8s/pro",
        "online-config",
    ] {
        assert!(!offered(dir), "{dir}");
    }
    for dir in [
        "pre-sale/src/main/resources",
        "backend/src/live/src/main/resources",
        "online-edu/config",
        "pre-sale",
        "src/main/resources-dev",
        "deploy/dev",
    ] {
        assert!(offered(dir), "{dir}");
    }
}

#[test]
fn a_production_profile_is_seen_behind_a_byte_order_mark() {
    let yml = format!("\u{feff}{SOME_SOURCE}  profiles:\n    active: prod\n");
    assert!(hosts("application.yml", &yml).is_empty());
    let properties = "\u{feff}spring.profiles.active=prod\nspring.datasource.url=jdbc:mysql://some-db:3306/app\n";
    assert!(hosts("application.properties", properties).is_empty());
    assert_eq!(
        hosts("application-dev.yml", &format!("\u{feff}{SOME_SOURCE}")),
        ["some-db"]
    );
}

#[test]
fn a_source_that_only_production_uses_gives_way_to_the_one_of_the_others() {
    let with = |condition: &str, rest: &str| {
        let text = format!(
            "{SOME_SOURCE}---\nspring:\n  config:\n    activate:\n      on-profile: '{condition}'\n{rest}"
        );
        hosts("application.yml", &text)
    };
    let team = "  datasource:\n    url: jdbc:mysql://team-db:3306/app\n";
    assert_eq!(with("!prod", team), ["team-db"]);
    assert_eq!(with("!prod & !uat", team), ["team-db"]);
    // 这一段没有数据源，公共的那个大家都在用。
    assert_eq!(with("!prod", "  application:\n    name: a\n"), ["some-db"]);
    // 不激活 dev 的多半是生产；激活 prod 时 `!uat` 也成立。
    for condition in ["!dev", "!prod | !uat"] {
        assert_eq!(with(condition, team), ["some-db"], "{condition}");
    }
    // 最常见的是成对写：`prod` 一段，`!prod` 一段。
    let production = "---\nspring:\n  config:\n    activate:\n      on-profile: prod\n  datasource:\n    url: jdbc:mysql://real-db:3306/app\n";
    for condition in ["!prod", "!prod & !uat"] {
        let pair = with(condition, &format!("{team}{production}"));
        assert_eq!(pair, ["team-db"], "{condition}");
    }
}

#[test]
fn the_folder_above_the_project_does_not_choose_the_first_source() {
    let configs = found(
        "/DevCode/app",
        &[
            ("a/src/main/resources/application-test.yml", SOME_SOURCE),
            ("b/src/main/resources/application-dev.yml", SOME_SOURCE),
        ],
    );
    assert!(configs[0].path.ends_with("application-dev.yml"));
}

#[test]
fn a_production_profile_is_seen_however_it_is_written() {
    for (file, text) in [
        (
            "application.properties",
            "spring.profiles.active[0]=prod\nspring.datasource.url=jdbc:mysql://x:3306/app\n",
        ),
        (
            "application.yml",
            "env: prod\nspring:\n  profiles:\n    active: ${env:dev}\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
        ),
        (
            "application.yml",
            "spring:\n  profiles:\n    active:\n      - common\n      - prod\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
        ),
        (
            "application.yml",
            "spring: {profiles: {active: prod}}\napp:\n  datasource:\n    url: jdbc:mysql://x:3306/app\n",
        ),
    ] {
        assert!(hosts(file, text).is_empty(), "{text}");
    }
}

#[test]
fn a_named_production_source_is_passed_over() {
    let text = |primary: &str| {
        format!(
            "spring:\n  datasource:\n    dynamic:\n      primary: {primary}\n      datasource:\n        archive:\n          url: jdbc:mysql://archive-db:3306/app\n        prod:\n          url: jdbc:mysql://prod-db:3306/app\n        test:\n          url: jdbc:mysql://test-db:3306/app\n"
        )
    };
    assert_eq!(
        hosts("application.yml", &text("test")),
        ["test-db", "archive-db"]
    );
    assert_eq!(
        hosts("application.yml", &text("prod")),
        ["archive-db", "test-db"]
    );
    let only = "spring:\n  datasource:\n    dynamic:\n      datasource:\n        prod:\n          url: jdbc:mysql://prod-db:3306/app\n";
    assert!(hosts("application.yml", only).is_empty());
}

#[test]
fn a_changed_configuration_is_not_run_on_the_old_connection() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/project"));
    let path = format!("/project/{RESOURCES}/application-dev.yml");
    mock.add_file(&path, SOME_SOURCE);
    let project = mock.invocation().project().unwrap();
    let config = discover_configs(&project).unwrap().remove(0);
    let connected = |target: &str| {
        mock.add_file(
            ".openidea/data-sources.toml",
            &format!(
                "[[data-source]]\nid = \"host-id\"\nname = \"{}\"\ndriver = \"mysql\"\npluginSourceId = \"{target}\"\n\n[data-source.options]\npluginSourceId = \"no\"\n",
                config.source.name
            ),
        );
        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "host-id".into(),
                name: config.source.name.clone(),
                driver: "mysql".into(),
                database: Some("app".into()),
            }],
        );
        let choices = crate::config::sources::data_source_choices(&project);
        assert_eq!(choices.len(), 1);
        choices[0].connected
    };
    assert!(connected(&config.source.id));
    assert!(!connected("mybatisx-sql-0123456789abcdef-old"));
}

#[test]
fn every_named_source_of_a_file_is_offered_under_its_own_name() {
    assert_eq!(
        sources("application-dev.yml", DYNAMIC),
        pairs(&[
            ("application-dev.yml", "master-db"),
            ("application-dev.yml · archive", "archive-db"),
            ("application-dev.yml · slave", "slave-db"),
        ])
    );
    // 若依的写法，没启用的从库地址是空的。
    let druid = "spring:\n  datasource:\n    druid:\n      master:\n        url: jdbc:mysql://m:3306/app\n      slave:\n        enabled: false\n        url:\n      report:\n        url: jdbc:mysql://r:3306/app\n";
    assert_eq!(
        sources("application-dev.yml", druid),
        pairs(&[
            ("application-dev.yml", "m"),
            ("application-dev.yml · report", "r"),
        ])
    );
    let separate = "order:\n  datasource:\n    url: jdbc:mysql://o:3306/app\nuser:\n  datasource:\n    url: jdbc:mysql://u:3306/app\n";
    assert_eq!(
        sources("application-dev.yml", separate),
        pairs(&[
            ("application-dev.yml", "o"),
            ("application-dev.yml · user", "u")
        ])
    );
    // 连接池里写的和外层是同一个数据源。
    let pooled = "spring:\n  datasource:\n    url: jdbc:mysql://outer:3306/app\n    hikari:\n      jdbc-url: jdbc:mysql://inner:3306/app\n";
    assert_eq!(
        sources("application-dev.yml", pooled),
        pairs(&[("application-dev.yml", "inner")])
    );
}

#[test]
fn an_empty_password_replaces_the_one_of_the_base_file() {
    let base = "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://base-db:3306/app\n    username: admin\n    password: secret-base\n";
    let dev =
        "  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n    username: root\n    password:";
    for empty in ["", " # 没有", " ~", " null", " ''"] {
        for end in [
            "\n",
            "\n    driver-class-name: x\n",
            "\n\n# 完\nserver:\n  port: 1\n",
        ] {
            let file = format!("spring:\n{dev}{empty}{end}");
            assert_eq!(
                logins(&[("application.yml", base), ("application-dev.yml", &file)]),
                [["application-dev.yml", "dev-db", "root", ""]],
                "{file}"
            );
            let document = format!("{base}---\nspring:\n  profiles: dev\n{dev}{empty}{end}");
            assert_eq!(
                logins(&[("application.yml", &document)]),
                [["application.yml", "dev-db", "root", ""]],
                "{document}"
            );
        }
    }
}

#[test]
fn what_yaml_only_refers_to_is_not_sent_as_a_password() {
    for (written, expected) in [
        ("*pw", ""),
        ("~", ""),
        ("null", ""),
        ("&own p", "p"),
        ("'*pw'", "*pw"),
        ("'~'", "~"),
    ] {
        let text = format!(
            "secret: &pw S3cret\nspring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n    password: {written}\n"
        );
        assert_eq!(
            logins(&[("application-dev.yml", &text)]),
            [["application-dev.yml", "db", "u", expected]],
            "{written}"
        );
    }
    // `db.password` 是别的东西的密码。
    let other = "db:\n  password: other\nspring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    username: u\n";
    assert_eq!(
        logins(&[("application-dev.yml", other)]),
        [["application-dev.yml", "db", "u", ""]]
    );
}

#[test]
fn named_sources_keep_their_name_when_modules_share_a_file_name() {
    let name = |module: &str| format!("{module}/config/application-dev.yml");
    let configs = found(
        "/project",
        &[
            ("src/main/resources/application-dev.yml", DYNAMIC),
            ("src/main/resources/sub/application-dev.yml", DYNAMIC),
            (&name("a"), DYNAMIC),
        ],
    );
    let names: BTreeSet<_> = configs.iter().map(|c| c.source.name.clone()).collect();
    assert_eq!(names.len(), configs.len(), "{names:?}");
    assert_eq!(names.iter().filter(|n| n.ends_with(" · slave")).count(), 3);
}

#[test]
fn errors_about_a_url_never_show_what_is_in_it() {
    let error = |url: &str| {
        let mock = MockHost::install();
        mock.add_file(
            &format!("/project/{DEV_YML}"),
            &format!("spring:\n  datasource:\n    url: {url}\n"),
        );
        discover_configs(&mock.invocation().project().unwrap())
            .unwrap_err()
            .to_string()
    };
    for url in [
        "jdbc:dm://db:5236/app?user=SYSDBA&password=S3cret",
        "jdbc:mysql:thin//root:S3cret@db/app",
        "root:S3cret@db:3306/app",
        "jdbc:mysql://${HOST:3306/app?password=S3cret",
        "ENC(S3cret)",
        // MySQL 驱动也认这种写法，密码就在地址里。
        "jdbc:mysql://address=(host=db)(port=3306)(user=root)(password=S3cret)/app",
        "jdbc:mysql://(password=S3cret,host=db,port=3306)/app",
        "jdbc:mysql://[(host=db,password=S3cret)]/app",
        // 密码里的 `/` 没有转义。
        "jdbc:mysql://root:S3cret/x@db:3306/app",
    ] {
        let error = error(url);
        assert!(!error.contains("S3cret"), "{error}");
        assert!(error.contains("application-dev.yml"), "{error}");
    }
    assert!(error("jdbc:dm://db:5236/app").contains("jdbc:dm"));
}

#[test]
fn an_unreadable_configuration_does_not_hide_the_others() {
    let mock = MockHost::install();
    // 带 `..` 的路径列得出来，读的时候会被宿主拒绝。
    let unreadable = "/project/a/../application-dev.yml";
    mock.add_file(unreadable, SOME_SOURCE);
    let project = mock.invocation().project().unwrap();
    assert!(project.read_file(unreadable).is_err());
    let error = discover_configs(&project).unwrap_err().to_string();
    assert!(error.contains(unreadable), "{error}");
    mock.add_file(&format!("/project/{DEV_YML}"), SOME_SOURCE);
    assert_eq!(discover_configs(&project).unwrap().len(), 1);
}

#[test]
fn schema_and_required_encryption_reach_the_host() {
    let source = |url: &str| {
        let text = format!("spring:\n  datasource:\n    url: {url}\n    username: u\n");
        parse_config(DEV_YML, &text).unwrap().source
    };
    let schema = source("jdbc:postgresql://db:5432/app?currentSchema=biz&stringtype=unspecified");
    assert_eq!(
        schema.options,
        [("search_path".to_owned(), "biz".to_owned())]
    );
    assert_eq!(schema.url, None);

    for (url, expected) in [
        (
            "jdbc:postgresql://root:S3cret@db:5432/a%20b?sslmode=verify-full&sslrootcert=/ca/root.crt&password=S3cret",
            "jdbc:postgresql://db:5432/a%2520b?sslmode=verify-full&sslrootcert=%2Fca%2Froot.crt",
        ),
        (
            "jdbc:postgresql://[::1]:5432/app?ssl=true",
            "jdbc:postgresql://[::1]:5432/app?sslmode=verify-full",
        ),
        (
            "jdbc:postgresql://db/app?ssl=true&sslfactory=org.postgresql.ssl.NonValidatingFactory",
            "jdbc:postgresql://db/app?sslmode=require",
        ),
        (
            "jdbc:mysql://db:3306/app?useSSL=true&requireSSL=true",
            "jdbc:mysql://db:3306/app?sslmode=require",
        ),
        (
            "jdbc:mysql://db:3306/app?sslMode=VERIFY_IDENTITY",
            "jdbc:mysql://db:3306/app?sslmode=verify-full",
        ),
        (
            "jdbc:sqlserver://db:1433;databaseName=a;encrypt=true;trustServerCertificate=false",
            "jdbc:sqlserver://db:1433/a?sslmode=verify-full",
        ),
    ] {
        assert_eq!(source(url).url.as_deref(), Some(expected), "{url}");
    }
    // 没有要求加密的照旧，由宿主自己协商。
    for url in [
        "jdbc:mysql://db:3306/app?useSSL=false&serverTimezone=UTC",
        "jdbc:mysql://db:3306/app?useSSL=true",
        "jdbc:postgresql://db:5432/app?sslmode=prefer",
        "jdbc:sqlserver://db:1433;databaseName=a;encrypt=true;trustServerCertificate=true",
    ] {
        assert_eq!(source(url).url, None, "{url}");
    }
}

#[test]
fn profile_groups_count_only_when_they_are_active() {
    let base = |active: &str| {
        format!(
            "spring:\n  profiles:\n    active: {active}\n    group:\n      dev: devdb\n      hc:\n        - common\n        - proddb\n      prod: proddb\n  datasource:\n    username: shared\n"
        )
    };
    let configs = |active: &str| {
        let base = base(active);
        found(
            "/project",
            &[
                (&format!("{RESOURCES}/application.yml"), base.as_str()),
                (&format!("{RESOURCES}/application-devdb.yml"), SOME_SOURCE),
            ],
        )
        .into_iter()
        .map(|config| (config.source.name, config.source.user))
        .collect::<Vec<_>>()
    };
    let user = Some("shared".to_owned());
    let dev = configs("dev");
    assert!(dev.contains(&("MyBatisX / application.yml (dev, devdb)".to_owned(), user)));
    // hc 会带上 proddb，公共文件整个不用。
    assert!(configs("hc").iter().all(|(_, user)| user.is_none()));
}

#[test]
fn a_production_bootstrap_also_rules_out_the_application_file() {
    let offered = |active: &str| {
        let bootstrap = format!("spring:\n  profiles:\n    active: {active}\n");
        found(
            "/project",
            &[
                (&format!("{RESOURCES}/bootstrap.yml"), bootstrap.as_str()),
                (&format!("{RESOURCES}/application.yml"), SOME_SOURCE),
                (&format!("{RESOURCES}/application-dev.yml"), SOME_SOURCE),
                ("other/src/main/resources/application.yml", SOME_SOURCE),
            ],
        )
        .len()
    };
    assert_eq!(offered("dev"), 3);
    assert_eq!(offered("prod"), 2);
}

#[test]
fn a_production_profile_split_over_two_base_files_is_seen() {
    let base = format!("{SOME_SOURCE}  profiles:\n    active: ${{env:dev}}\n");
    let offered = |env: &str| {
        let properties = format!("env={env}\n");
        found(
            "/project",
            &[
                (&format!("{RESOURCES}/application.yml"), base.as_str()),
                (
                    &format!("{RESOURCES}/application.properties"),
                    properties.as_str(),
                ),
            ],
        )
        .len()
    };
    assert_eq!(offered("test"), 1);
    assert_eq!(offered("prod"), 0);
}
