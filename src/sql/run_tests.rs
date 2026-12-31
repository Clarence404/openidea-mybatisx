use crate::config::connect::SourceHost;
use crate::config::connect::connect_config;
use crate::config::discover::SqlConfig;
use crate::config::discover::discover_configs;
use crate::config::discover::parse_config;
use crate::config::entries::expand_placeholders;
use crate::config::test_support::DEV_YML;
use crate::config::test_support::postgres;
use crate::config::test_support::{FakeHost, RESOURCES, SOME_SOURCE, found, hosts, logins};
use crate::sql::run::dialog_payload;
use crate::sql::run::prepare;
use crate::sql::run::preview_form;
use crate::sql::run::{query_config, statement_sql_preview};
use crate::syntax::xml::parse_mapper;
use openidea_plugin::Error;
use openidea_plugin::mock::MockHost;
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// 运行一次，查询依次报 `errors` 里的错，报完就成功；返回登录次数、查询次数、有没有结果。
fn runs(host: &FakeHost, config: &SqlConfig, errors: Vec<Error>) -> (usize, usize, bool) {
    let errors = RefCell::new(errors);
    let queries = RefCell::new(0);
    let logins = host.logins.borrow().len();
    let result = query_config(host, config, |_| {
        *queries.borrow_mut() += 1;
        let mut errors = errors.borrow_mut();
        if errors.is_empty() {
            return Ok(Default::default());
        }
        Err(errors.remove(0))
    });
    let logins = host.logins.borrow().len() - logins;
    (logins, queries.into_inner(), result.is_ok())
}

#[test]
fn extracts_dedented_sql_preview_from_statement() {
    let xml = "<mapper namespace=\"demo.M\">\n    <select id=\"tree\">\n        select id\n        from demo\n    </select>\n</mapper>";
    let mapper = parse_mapper(xml).unwrap();
    let statement = mapper.statement("tree").unwrap();
    assert_eq!(
        statement_sql_preview(xml, statement),
        "select id\nfrom demo"
    );
}

#[test]
fn discovers_and_merges_base_and_profile_configs() {
    let mock = MockHost::install();
    let project = mock.invocation().project().unwrap();
    mock.add_file(
        "src/main/resources/application.yml",
        "spring:\n  profiles:\n    active: dev\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:3306/base\n    username: dev\n    password: \"p#ss\"\n",
    );
    mock.add_file(
        "src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://${DB_HOST:127.0.0.1}:3306/dev\n    password: devpass\n",
    );
    mock.add_file(
        "src/main/resources/application-prod.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://prod:3306/prod\n",
    );
    mock.add_file(
        "target/classes/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://target:3306/target\n",
    );
    mock.add_file(
        "product-service/src/main/resources/application-local.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://product:3306/product\n",
    );

    let configs = discover_configs(&project).unwrap();
    assert!(
        configs
            .iter()
            .all(|config| !config.path.contains("prod.yml") && !config.path.contains("target/"))
    );
    let dev = configs
        .iter()
        .find(|config| {
            config
                .path
                .ends_with("src/main/resources/application-dev.yml")
        })
        .unwrap();
    assert_eq!(dev.source.database.as_deref(), Some("dev"));
    assert_eq!(dev.source.user.as_deref(), Some("dev"));
    assert_eq!(dev.password.as_deref(), Some("devpass"));
    assert!(dev.source.name.starts_with("MyBatisX / "));
    assert!(
        configs
            .iter()
            .all(|config| !config.path.ends_with("src/main/resources/application.yml"))
    );

    let local = configs
        .iter()
        .find(|config| config.path.ends_with("application-local.yml"))
        .unwrap();
    assert_eq!(local.source.database.as_deref(), Some("product"));
    assert_eq!(
        local.source.name,
        "MyBatisX / product-service/application-local.yml"
    );
}

#[test]
fn a_live_connection_is_used_again() {
    let host = FakeHost::default();
    let config = postgres("a.test", "    password: old\n");
    assert_eq!(runs(&host, &config, vec![]), (1, 1, true));
    assert_eq!(runs(&host, &config, vec![]), (0, 1, true));
    // 地址或密码变了就要重新连接。
    assert_eq!(runs(&host, &postgres("b.test", ""), vec![]), (1, 1, true));
    let changed = postgres("b.test", "    password: new\n");
    assert_eq!(runs(&host, &changed, vec![]), (1, 1, true));
    assert_eq!(runs(&host, &changed, vec![]), (0, 1, true));
}

#[test]
fn a_connection_that_is_gone_is_opened_again_once() {
    let failed = |message: &str| Error::Failed(message.into());
    let invalid = |message: &str| Error::Invalid(message.into());
    let denied = |message: &str| Error::Denied(message.into());
    let host = FakeHost::default();
    let config = postgres("a.test", "");
    assert_eq!(runs(&host, &config, vec![]), (1, 1, true));
    for gone in [
        failed("connection reset by peer"),
        invalid("Connect the data source in the Database tool window first"),
        denied("[28P01] password authentication failed"),
    ] {
        let message = gone.to_string();
        assert_eq!(runs(&host, &config, vec![gone]), (1, 2, true), "{message}");
    }
    // 重新连上还是不行，就到此为止。
    let twice = vec![failed("reset"), failed("reset")];
    assert_eq!(runs(&host, &config, twice), (1, 2, false));
    // SQL 写错了、等到超时、没有权限，都不是连接的问题。
    for other in [
        invalid("[42P01] relation \"t\" does not exist"),
        failed("Database query execution timed out"),
        denied("database.query"),
    ] {
        let message = other.to_string();
        let once = runs(&host, &config, vec![other]);
        assert_eq!(once, (0, 1, false), "{message}");
    }
}

#[test]
fn the_preview_shows_the_sql_that_will_run() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/M.xml",
        r#"<mapper namespace="a.M">
    <sql id="Columns">
        id, order_no, customer_id
    </sql>
    <select id="search">
        select <include refid="Columns"/>
        from orders
        <where>
            <if test="query.status != null">
                and status = #{query.status}
            </if>
            <if test="query.customerIds != null and query.customerIds.size() > 0">
                and customer_id in
                <foreach collection="query.customerIds" item="id" open="(" separator="," close=")">#{id}</foreach>
            </if>
        </where>
        order by created_at desc
    </select>
    <select id="byIds">
        select id from orders where id in
        <foreach collection="ids" item="id" open="(" separator="," close=")">#{id}</foreach>
    </select>
</mapper>"#,
    );
    mock.add_file(
        &format!("/project/{DEV_YML}"),
        "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n",
    );
    let ctx = mock.invocation();
    let pending = prepare(&ctx, "/project/M.xml", "search").unwrap();
    let preview = |status: &str, ids: &str| {
        let fields = json!({"query.status": {"type": "string", "value": status}, "query.customerIds": {"type": "array", "value": ids}});
        preview_form(&pending, "", &fields)
    };
    let words = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let bare = "select id, order_no, customer_id from orders order by created_at desc";
    assert_eq!(words(&preview("", "").unwrap()), bare);
    assert_eq!(
        words(&preview("PAID", "[1, 2, 3]").unwrap()),
        "select id, order_no, customer_id from orders WHERE status = 'PAID' and customer_id in (1,2,3) order by created_at desc"
    );
    // 填到一半不合法时说明原因。
    let half = preview("PAID", "[1, 2").unwrap_err().to_string();
    assert!(half.contains("query.customerIds"), "{half}");

    let payload = dialog_payload(&pending);
    assert_eq!(words(payload["sqlPreview"].as_str().unwrap()), bare);
    assert_eq!(payload["sqlRendered"], json!(true));
    // 集合没填时 MyBatis 会报错，先显示原文。
    let pending = prepare(&ctx, "/project/M.xml", "byIds").unwrap();
    let payload = dialog_payload(&pending);
    assert_eq!(payload["sqlRendered"], json!(false));
    assert!(payload["sqlPreview"].as_str().unwrap().contains("<foreach"));
}

/// `popup = true` 的窗口在 IDE 失去焦点时会关掉：去别处复制一个 id 回来，填好的参数就没了。
#[test]
fn the_dialogs_stay_open_while_another_program_is_used() {
    assert!(!include_str!("../../plugin.toml").contains("popup"));
}

#[test]
fn production_environments_are_not_offered() {
    for name in [
        "prod",
        "prod1",
        "prod01",
        "prodcn",
        "hcprod",
        "hc-prod",
        "prod-cn",
        "prd2",
        "uat",
        "online",
        "live",
        "pre",
        "pro",
        "stg",
        "staging",
        "release",
        "gray",
        "hcuat",
        "product",
        "生产",
        "线上环境",
    ] {
        let file = format!("application-{name}.yml");
        assert!(hosts(&file, SOME_SOURCE).is_empty(), "{name}");
        let document = format!("spring:\n  profiles: {name}\n---\n{SOME_SOURCE}");
        assert!(hosts("application.yml", &document).is_empty(), "{name}");
    }
    for name in [
        "dev",
        "hc-dev",
        "test",
        "local",
        "sit",
        "product-service",
        "producer",
        "preview",
        "project",
        "nonprod",
        "non-prod",
    ] {
        let file = format!("application-{name}.yml");
        assert_eq!(hosts(&file, SOME_SOURCE), ["some-db"], "{name}");
    }
}

#[test]
fn a_base_file_that_activates_production_rules_out_the_other_base_files() {
    let active = "spring:\n  profiles:\n    active: prod\n";
    let source = "spring.datasource.url=jdbc:mysql://some-db:3306/app\n";
    for (activating, text, holding, source) in [
        (
            "application.properties",
            "spring.profiles.active=prod\n",
            "application.yml",
            SOME_SOURCE,
        ),
        ("application.yml", active, "application.properties", source),
        ("application.yaml", active, "application.yml", SOME_SOURCE),
        // Spring 把 `config/` 和它的上级目录一起读。
        (
            "application.yml",
            active,
            "config/application.yml",
            SOME_SOURCE,
        ),
        (
            "config/application.yml",
            active,
            "application.yml",
            SOME_SOURCE,
        ),
    ] {
        let path = |file: &str| format!("{RESOURCES}/{file}");
        let configs = found(
            "/project",
            &[
                (&path(activating), text),
                (&path(holding), source),
                (&path("application-dev.yml"), SOME_SOURCE),
                ("other/src/main/resources/application.yml", SOME_SOURCE),
            ],
        );
        let offered: Vec<_> = configs.iter().map(|config| config.path.as_str()).collect();
        assert_eq!(
            offered,
            [
                "/project/src/main/resources/application-dev.yml",
                "/project/other/src/main/resources/application.yml",
            ],
            "{activating} + {holding}"
        );
    }
}

#[test]
fn production_is_also_known_by_other_names() {
    for name in [
        "formal",
        "official",
        "shengchan",
        "zhengshi",
        "yufa",
        "formal2",
    ] {
        assert!(
            hosts(&format!("application-{name}.yml"), SOME_SOURCE).is_empty(),
            "{name}"
        );
    }
    // 模块名里有这些词不算。
    let module = "official-account/src/main/resources/application-dev.yml";
    assert_eq!(found("/project", &[(module, SOME_SOURCE)]).len(), 1);
}

#[test]
fn a_document_for_a_cloud_platform_is_not_development() {
    for key in ["on-cloud-platform", "onCloudPlatform"] {
        let text = format!(
            "{SOME_SOURCE}---\nspring:\n  config:\n    activate:\n      {key}: kubernetes\n  datasource:\n    url: jdbc:mysql://cluster-db:3306/app\n"
        );
        assert_eq!(hosts("application.yml", &text), ["some-db"]);
    }
}

#[test]
fn a_profile_that_cannot_be_read_counts_as_production() {
    for profiles in [
        "    active:\n      prod\n",
        "    active: >-\n      prod\n",
        "    active: dev,\n      prod\n",
        "    active: *env\n",
        "    active: &env prod\n",
    ] {
        let text = format!("{SOME_SOURCE}  profiles:\n{profiles}");
        assert!(hosts("application.yml", &text).is_empty(), "{text}");
    }
    let anchored = format!("{SOME_SOURCE}  profiles: &p\n    active: prod\n");
    assert!(hosts("application.yml", &anchored).is_empty());
    let imported = format!("{SOME_SOURCE}  config:\n    import: classpath:application-prod.yml\n");
    assert!(hosts("application.yml", &imported).is_empty());
    let document = "server:\n  port: 1\n---\nspring:\n  config:\n    activate:\n      on-profile:\n        prod\n  datasource:\n    url: jdbc:mysql://some-db:3306/app\n";
    assert!(hosts("application.yml", document).is_empty());
}

#[test]
fn a_base_file_with_its_own_source_is_offered_after_the_development_one() {
    let text =
        |host: &str| format!("spring:\n  datasource:\n    url: jdbc:mysql://{host}:3306/app\n");
    let configs = found(
        "/project",
        &[
            (&format!("{RESOURCES}/application.yml"), &text("base-db")),
            (&format!("{RESOURCES}/application-dev.yml"), &text("dev-db")),
        ],
    );
    let hosts: Vec<_> = configs
        .into_iter()
        .filter_map(|config| config.source.host)
        .collect();
    assert_eq!(hosts, ["dev-db", "base-db"]);
}

#[test]
fn documents_of_a_properties_file_are_kept_apart() {
    let text = |profile: &str| {
        format!(
            "spring.datasource.url=jdbc:mysql://dev-db:3306/app\n#---\nspring.config.activate.on-profile={profile}\nspring.datasource.url=jdbc:mysql://other-db:3306/app\n#---\nspring.config.activate.on-profile=test\nserver.port=9\n"
        )
    };
    // 激活 test 时用的是公共部分的地址，生产那段的不会混进来。
    assert_eq!(hosts("application.properties", &text("prod")), ["dev-db"]);
    assert_eq!(hosts("application.properties", &text("sit")), ["dev-db"]);
}

#[test]
fn one_profile_is_chosen_when_every_document_has_one() {
    let text = "spring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: sit\n  datasource:\n    url: jdbc:mysql://sit-db:3306/app\n";
    assert_eq!(hosts("application.yml", text), ["dev-db"]);
}

#[test]
fn placeholders_use_the_properties_of_the_file() {
    let text = "db:\n  host: 10.0.0.5\nspring:\n  datasource:\n    url: jdbc:mysql://${db.host:localhost}:${DB_PORT:3307}/app\n";
    assert_eq!(hosts("application-dev.yml", text), ["10.0.0.5"]);
    // 互相引用、层层翻倍时要能停下来。
    let mut values = BTreeMap::from([("loop".to_owned(), "${loop}".to_owned())]);
    for i in 0..30 {
        values.insert(format!("k{i}"), format!("${{k{0}}}${{k{0}}}", i + 1));
    }
    assert!(expand_placeholders("${loop}", &values).is_err());
    assert!(expand_placeholders("${k0}", &values).is_err());
}

#[test]
fn sources_in_a_yaml_list_never_share_a_password() {
    let first = "name: a\n        url: jdbc:mysql://a-db:3306/app\n        username: ua\n        password: secret-a\n";
    let rest = "      - name: b\n        url: jdbc:mysql://b-db:3306/app\n      - name: prod\n        url: jdbc:mysql://real-db:3306/app\n      - env: online\n        url: jdbc:mysql://real-db:3306/app\n      - name: c\n        url: jdbc:mysql://c-db:3306/app\n        username: root\n        password:\n";
    for text in [
        format!("app:\n  config:\n    datasources:\n      - {first}{rest}"),
        // `-` 单独一行。
        format!("app:\n  config:\n    datasources:\n      -\n        {first}{rest}"),
        // 和上一级的键对齐，后面还有别的键。
        format!("app:\n  config:\n      datasources:\n      - {first}{rest}      other: 1\n"),
    ] {
        assert_eq!(
            logins(&[("application-dev.yml", &text)]),
            [
                ["application-dev.yml", "a-db", "ua", "secret-a"],
                ["application-dev.yml · b", "b-db", "", ""],
                ["application-dev.yml · c", "c-db", "root", ""],
            ],
            "{text}"
        );
    }
    // 没有名字的用位置区分；连接池里写的只属于这一项。
    let unnamed = "spring:\n  datasource:\n    list:\n    - url: jdbc:mysql://a-db:3306/app\n      hikari:\n        username: ua\n        password: secret-a\n    - url: jdbc:mysql://b-db:3306/app\n";
    assert_eq!(
        logins(&[("application-dev.yml", unnamed)]),
        [
            ["application-dev.yml", "a-db", "ua", "secret-a"],
            ["application-dev.yml · list[1]", "b-db", "", ""],
        ]
    );
}

#[test]
fn usual_ways_to_write_a_source_are_understood() {
    for (file, text) in [
        (
            "application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:p6spy:mysql://db:3306/app?useSSL=false\n    username: u\n    password: p\n",
        ),
        (
            "application-dev.yml",
            "spring:\n  datasource:\n    jdbcUrl: jdbc:mysql:replication://db:3306,other:3306/app\n    username: u\n    password: p\n",
        ),
        (
            "application-dev.yml",
            "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    druid:\n      username: u\n      password: p\n",
        ),
        (
            "application-dev.yml",
            "spring:\n  datasource:\n    order:\n      jdbc-url: jdbc:mysql://db:3306/app\n      hikari:\n        username: u\n        password: p\n",
        ),
        (
            "application-dev.properties",
            "# 由工具导出\nspring.datasource.url=jdbc\\:mysql\\://db\\:3306/app\nspring.datasource.username : u\nspring.datasource.password p\n",
        ),
    ] {
        let configs = found("/project", &[(&format!("{RESOURCES}/{file}"), text)]);
        assert_eq!(configs.len(), 1, "{text}");
        let config = &configs[0];
        assert_eq!(config.source.host.as_deref(), Some("db"), "{text}");
        assert_eq!(config.source.port, Some(3306), "{text}");
        assert_eq!(config.source.database.as_deref(), Some("app"), "{text}");
        assert_eq!(config.source.user.as_deref(), Some("u"), "{text}");
        assert_eq!(config.password.as_deref(), Some("p"), "{text}");
    }
}

#[test]
fn an_encrypted_password_is_treated_as_missing() {
    let text = |password: &str| {
        format!(
            "spring:\n  datasource:\n    url: jdbc:mysql://db:3306/app\n    password: {password}\n"
        )
    };
    for password in ["ENC(abcDEF==)", "'{cipher}0a1b'"] {
        let config = parse_config(DEV_YML, &text(password)).unwrap();
        assert_eq!(config.password, None, "{password}");
        // 用户在 IDE 里填的密码不会被密文盖掉。
        let host = FakeHost::default();
        host.set_credential(&config.source.id, "typed").unwrap();
        connect_config(&host, &config).unwrap();
        let logins = host.logins.borrow();
        assert_eq!(*logins, [("db".to_owned(), Some("typed".to_owned()))]);
    }
    let druid = format!(
        "{}    druid:\n      connection-properties: config.decrypt=true;config.decrypt.key=k\n",
        text("abcDEF==")
    );
    assert_eq!(parse_config(DEV_YML, &druid).unwrap().password, None);
    let plain = parse_config(DEV_YML, &text("ENCODED")).unwrap();
    assert_eq!(plain.password.as_deref(), Some("ENCODED"));
}

#[test]
fn a_single_file_with_a_production_document_still_offers_development() {
    let documents = |active: &str, last: &str| {
        format!(
            "{active}server:\n  port: 1\n---\nspring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: '{last}'\n  datasource:\n    url: jdbc:mysql://last-db:3306/app\n"
        )
    };
    let active = "spring:\n  profiles:\n    active: test\n";
    for last in ["prod", "!dev & !test", "online", "prod | dr"] {
        assert_eq!(hosts("application.yml", &documents("", last)), ["dev-db"]);
        assert_eq!(
            hosts("application.yml", &documents(active, last)),
            ["test-db"]
        );
    }
    // 只有公共部分和生产：公共部分多半就是生产在用的。
    let shared =
        format!("{SOME_SOURCE}---\nspring:\n  profiles: prod\n  datasource:\n    password: x\n");
    assert!(hosts("application.yml", &shared).is_empty());
    assert!(hosts("application.yml", &format!("{active}---\n{shared}")).is_empty());
}

#[test]
fn documents_for_another_profile_do_not_leak_into_a_profile_file() {
    let base = "spring:\n  profiles:\n    active: dev\n---\nspring:\n  profiles: dev\n  datasource:\n    url: jdbc:mysql://dev-db:3306/app\n---\nspring:\n  profiles: test\n  datasource:\n    url: jdbc:mysql://test-db:3306/app\n";
    let path = |file: &str| format!("{RESOURCES}/{file}");
    let configs = found(
        "/project",
        &[
            (&path("application.yml"), base),
            (&path("application-test.yml"), "server:\n  port: 1\n"),
        ],
    );
    let test = configs
        .iter()
        .find(|config| config.path.ends_with("application-test.yml"))
        .unwrap();
    assert_eq!(test.source.host.as_deref(), Some("test-db"));
}

#[test]
fn a_url_that_points_to_a_production_property_is_left_out() {
    let text = |name: &str| {
        format!(
            "db:\n  prod:\n    url: jdbc:mysql://prod-db:3306/app\n  dev:\n    url: jdbc:mysql://dev-db:3306/app\nspring:\n  datasource:\n    url: ${{db.{name}.url}}\n"
        )
    };
    assert!(hosts("application.yml", &text("prod")).is_empty());
    assert_eq!(hosts("application.yml", &text("dev")), ["dev-db"]);
    assert!(hosts("application.yml", &text("${ENV:prod}")).is_empty());
}
