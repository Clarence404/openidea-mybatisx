use crate::config::jdbc::parse_jdbc_url;

#[test]
fn parses_jdbc_host_and_database() {
    let parsed = parse_jdbc_url("jdbc:mysql://localhost:3306/app?useSSL=false").unwrap();
    assert_eq!(parsed.driver, "mysql");
    assert_eq!(parsed.host.as_deref(), Some("localhost"));
    assert_eq!(parsed.port, Some(3306));
    assert_eq!(parsed.database.as_deref(), Some("app"));
    assert!(
        parsed
            .options
            .iter()
            .any(|(key, value)| key == "useSSL" && value == "false")
    );
}

#[test]
fn parses_oracle_easy_connect_url() {
    let parsed = parse_jdbc_url("jdbc:oracle:thin:@//db.internal:1521/orclpdb").unwrap();
    assert_eq!(parsed.driver, "oracle");
    assert_eq!(parsed.host.as_deref(), Some("db.internal"));
    assert_eq!(parsed.port, Some(1521));
    assert_eq!(parsed.database.as_deref(), Some("orclpdb"));

    let with_creds =
        parse_jdbc_url("JDBC:ORACLE:THIN:scott/tiger@//10.0.0.8/svc?connectTimeout=5000").unwrap();
    assert_eq!(with_creds.driver, "oracle");
    assert_eq!(with_creds.host.as_deref(), Some("10.0.0.8"));
    assert_eq!(with_creds.port, None);
    assert_eq!(with_creds.database.as_deref(), Some("svc"));
}

#[test]
fn parses_oracle_sid_and_tns_urls() {
    let sid = parse_jdbc_url("jdbc:oracle:thin:@127.0.0.1:1521:orcl").unwrap();
    assert_eq!(sid.driver, "oracle");
    assert_eq!(sid.host.as_deref(), Some("127.0.0.1"));
    assert_eq!(sid.port, Some(1521));
    assert_eq!(sid.database.as_deref(), Some("orcl"));

    let slash = parse_jdbc_url("jdbc:oracle:oci:@127.0.0.1:1521/xe").unwrap();
    assert_eq!(slash.driver, "oracle");
    assert_eq!(slash.host.as_deref(), Some("127.0.0.1"));
    assert_eq!(slash.port, Some(1521));
    assert_eq!(slash.database.as_deref(), Some("xe"));

    let ipv6 = parse_jdbc_url("jdbc:oracle:thin:@[2001:db8::1]:1521:orcl").unwrap();
    assert_eq!(ipv6.host.as_deref(), Some("2001:db8::1"));
    assert_eq!(ipv6.port, Some(1521));
    assert_eq!(ipv6.database.as_deref(), Some("orcl"));

    let tns = parse_jdbc_url(
        "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST = ora.local)(PORT = 1522))(CONNECT_DATA=(SERVICE_NAME = sales)))",
    )
    .unwrap();
    assert_eq!(tns.driver, "oracle");
    assert_eq!(tns.host.as_deref(), Some("ora.local"));
    assert_eq!(tns.port, Some(1522));
    assert_eq!(tns.database.as_deref(), Some("sales"));
}

#[test]
fn parses_sqlite_urls() {
    let unix = parse_jdbc_url("jdbc:sqlite:/path/app.db").unwrap();
    assert_eq!(unix.driver, "sqlite");
    assert_eq!(unix.host, None);
    assert_eq!(unix.port, None);
    assert_eq!(unix.database.as_deref(), Some("/path/app.db"));

    let relative = parse_jdbc_url("jdbc:sqlite:./data/app.db").unwrap();
    assert_eq!(relative.database.as_deref(), Some("./data/app.db"));

    let triple_slash = parse_jdbc_url("jdbc:sqlite:///var/lib/app.db").unwrap();
    assert_eq!(triple_slash.database.as_deref(), Some("/var/lib/app.db"));

    let uri = parse_jdbc_url("jdbc:sqlite:file:/tmp/app.db?mode=ro").unwrap();
    assert_eq!(uri.database.as_deref(), Some("/tmp/app.db"));

    let memory = parse_jdbc_url("jdbc:sqlite::memory:").unwrap();
    assert_eq!(memory.database.as_deref(), Some(":memory:"));

    let windows = parse_jdbc_url("jdbc:sqlite:C:/data/app.db").unwrap();
    assert_eq!(windows.database.as_deref(), Some("C:/data/app.db"));

    assert!(parse_jdbc_url("jdbc:sqlite:").is_none());
}

#[test]
fn preserves_non_secret_jdbc_options() {
    let mysql = parse_jdbc_url(
        "jdbc:mysql://user:secret@localhost:3306/app?useSSL=false&serverTimezone=Asia%2FShanghai&user=leak&password=secret",
    )
    .unwrap();
    assert!(mysql.options.contains(&("useSSL".into(), "false".into())));
    assert!(
        mysql
            .options
            .contains(&("serverTimezone".into(), "Asia/Shanghai".into()))
    );
    assert!(!mysql.options.iter().any(|(key, _)| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "user" | "password" | "username"
        )
    }));

    let sqlserver = parse_jdbc_url(
        "jdbc:sqlserver://localhost:1433;databaseName=app;encrypt=true;trustServerCertificate=true;password=secret",
    )
    .unwrap();
    assert_eq!(sqlserver.database.as_deref(), Some("app"));
    assert!(
        sqlserver
            .options
            .contains(&("encrypt".into(), "true".into()))
    );
    assert!(
        sqlserver
            .options
            .contains(&("trustServerCertificate".into(), "true".into()))
    );
    assert!(!sqlserver.options.iter().any(|(key, _)| {
        matches!(
            key.to_ascii_lowercase().as_str(),
            "password" | "databasename"
        )
    }));

    let sqlite = parse_jdbc_url("jdbc:sqlite:file:/tmp/app.db?mode=ro&cache=shared").unwrap();
    assert_eq!(sqlite.database.as_deref(), Some("/tmp/app.db"));
    assert!(sqlite.options.contains(&("mode".into(), "ro".into())));
    assert!(sqlite.options.contains(&("cache".into(), "shared".into())));
}
