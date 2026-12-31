//! JDBC 地址：拆出驱动、主机、端口和库名。

pub struct JdbcEndpoint {
    pub driver: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub options: Vec<(String, String)>,
}

/// 从 JDBC URL 提取驱动、主机、端口和数据库名（支持常见关系型数据库、Oracle Thin/SID 与 SQLite）。
pub fn parse_jdbc_url(url: &str) -> Option<JdbcEndpoint> {
    let trimmed = url.trim();
    let raw = strip_prefix_ignore_ascii_case(trimmed, "jdbc:").unwrap_or(trimmed);
    // 打印 SQL 的代理驱动，后面才是真正的地址。
    let raw = ["p6spy:", "log4jdbc:"]
        .iter()
        .find_map(|proxy| strip_prefix_ignore_ascii_case(raw, proxy))
        .unwrap_or(raw);
    let (scheme, rest) = raw.split_once(':')?;
    match scheme.to_ascii_lowercase().as_str() {
        "sqlite" | "sqlite3" => parse_sqlite_url(rest),
        "oracle" | "oracledb" => parse_oracle_url(rest),
        "mysql" | "mariadb" => {
            // `jdbc:mysql:replication://主,从/db`：用第一台。
            let rest = ["replication:", "loadbalance:"]
                .iter()
                .find_map(|mode| strip_prefix_ignore_ascii_case(rest, mode))
                .unwrap_or(rest);
            parse_authority_jdbc_url("mysql", rest)
        }
        "postgresql" | "postgres" => parse_authority_jdbc_url("postgres", rest),
        "sqlserver" | "mssql" => parse_authority_jdbc_url("sqlServer", rest),
        "clickhouse" => parse_authority_jdbc_url("clickhouse", rest),
        _ => None,
    }
}

pub fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// 解析 SQLite JDBC/文件 URL，例如 `jdbc:sqlite:/path/app.db`、`jdbc:sqlite:./app.db`、`jdbc:sqlite::memory:`。
pub fn parse_sqlite_url(rest: &str) -> Option<JdbcEndpoint> {
    let without_slashes = rest.strip_prefix("//").unwrap_or(rest);
    let without_file =
        strip_prefix_ignore_ascii_case(without_slashes, "file:").unwrap_or(without_slashes);
    let (path_part, query) = without_file.split_once('?').unwrap_or((without_file, ""));
    let path = path_part.trim();
    if path.is_empty() {
        return None;
    }
    let mut options = Vec::new();
    for pair in query.split('&') {
        push_jdbc_option(&mut options, pair);
    }
    Some(JdbcEndpoint {
        driver: "sqlite".to_owned(),
        host: None,
        port: None,
        database: Some(path.to_owned()),
        options,
    })
}

/// 解析 Oracle URL：支持 `jdbc:oracle:thin:@//host:1521/service`、`jdbc:oracle:thin:@host:1521:sid`、
/// `jdbc:oracle:thin:@host:1521/service`、`oracle://host:1521/service` 及 TNS 描述符。
pub fn parse_oracle_url(rest: &str) -> Option<JdbcEndpoint> {
    if rest.starts_with("//") {
        return parse_authority_jdbc_url("oracle", rest);
    }
    let target = if let Some((_, after)) = rest.split_once("@//") {
        format!("//{after}")
    } else if let Some((_, after)) = rest.rsplit_once('@') {
        after.to_owned()
    } else {
        return None;
    };
    let target = target.trim();
    if target.starts_with("//") {
        return parse_authority_jdbc_url("oracle", target);
    }
    let (target_main, query) = target.split_once('?').unwrap_or((target, ""));
    let mut options = Vec::new();
    for pair in query.split('&') {
        push_jdbc_option(&mut options, pair);
    }
    if target_main.starts_with('(') {
        let mut endpoint = parse_oracle_tns(target_main)?;
        endpoint.options = options;
        return Some(endpoint);
    }
    let main = target_main.split(';').next().unwrap_or(target_main);
    if let Some((host_port, service)) = main.split_once('/') {
        let (host, port) = split_host_port(host_port)?;
        let database = (!service.is_empty()).then(|| service.to_owned());
        return Some(JdbcEndpoint {
            driver: "oracle".to_owned(),
            host: Some(host),
            port,
            database,
            options,
        });
    }
    let (host, port, sid) = split_oracle_sid_endpoint(main)?;
    Some(JdbcEndpoint {
        driver: "oracle".to_owned(),
        host: Some(host),
        port,
        database: sid,
        options,
    })
}

/// 解析 `host:port:sid` 或 `[ipv6]:port:sid` 形式的 Oracle Thin SID 地址。
pub fn split_oracle_sid_endpoint(endpoint: &str) -> Option<(String, Option<u16>, Option<String>)> {
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host.to_owned(), None, None));
        }
        let after = after.strip_prefix(':')?;
        if let Some((port_str, sid)) = after.split_once(':') {
            let port = port_str.parse::<u16>().ok()?;
            let sid = (!sid.is_empty()).then(|| sid.to_owned());
            return Some((host.to_owned(), Some(port), sid));
        }
        let port = after.parse::<u16>().ok()?;
        return Some((host.to_owned(), Some(port), None));
    }
    let parts: Vec<&str> = endpoint.split(':').collect();
    match parts.as_slice() {
        [host] if !host.is_empty() => Some(((*host).to_owned(), None, None)),
        [host, port_str] if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            Some(((*host).to_owned(), Some(port), None))
        }
        [host, port_str, sid] if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            let sid = (!sid.is_empty()).then(|| (*sid).to_owned());
            Some(((*host).to_owned(), Some(port), sid))
        }
        _ => None,
    }
}

/// 从 Oracle TNS 描述符中提取 HOST、PORT 与 SERVICE_NAME/SID。
pub fn parse_oracle_tns(tns: &str) -> Option<JdbcEndpoint> {
    let host = extract_tns_field(tns, "HOST")?;
    let port = extract_tns_field(tns, "PORT").and_then(|v| v.parse::<u16>().ok());
    let database = extract_tns_field(tns, "SERVICE_NAME").or_else(|| extract_tns_field(tns, "SID"));
    Some(JdbcEndpoint {
        driver: "oracle".to_owned(),
        host: Some(host),
        port,
        database,
        options: Vec::new(),
    })
}

pub fn extract_tns_field(tns: &str, key: &str) -> Option<String> {
    let upper = tns.to_ascii_uppercase();
    let mut offset = 0;
    while let Some(open) = upper[offset..].find('(') {
        let content_start = offset + open + 1;
        let rest_upper = upper[content_start..].trim_start();
        let ws = upper[content_start..].len() - rest_upper.len();
        if let Some(after_key) = rest_upper.strip_prefix(key) {
            let after_key_trim = after_key.trim_start();
            if let Some(after_eq) = after_key_trim.strip_prefix('=') {
                let consumed = ws + key.len() + (after_key.len() - after_key_trim.len()) + 1;
                let value_start = content_start + consumed;
                let value_end = tns[value_start..].find(')')? + value_start;
                let value = tns[value_start..value_end].trim();
                if !value.is_empty() && !after_eq.trim_start().starts_with('(') {
                    return Some(value.to_owned());
                }
            }
        }
        offset = content_start;
    }
    None
}

/// 解析 `//host[:port][/database][;databaseName=...][?params]` 形式的通用 JDBC URL。
pub fn parse_authority_jdbc_url(driver: &str, rest: &str) -> Option<JdbcEndpoint> {
    let rest = rest.strip_prefix("//")?;
    let authority = rest.split(['/', ';', '?']).next()?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host_port = host_port.split(',').next().unwrap_or(host_port);
    // `address=(host=…)(password=…)`：MySQL 驱动认，这里不拆，也不能把里面的密码当成主机名。
    let (host, port) = split_host_port(host_port).filter(|(host, _)| !host.contains('('))?;
    let database = rest
        .split('/')
        .nth(1)
        .and_then(|value| value.split(['?', ';']).next())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            rest.split(';').find_map(|part| {
                strip_prefix_ignore_ascii_case(part.trim(), "databaseName=")
                    .or_else(|| strip_prefix_ignore_ascii_case(part.trim(), "database="))
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
        });
    let mut options = Vec::new();
    if let Some((_, query)) = rest.split_once('?') {
        for pair in query.split('&') {
            push_jdbc_option(&mut options, pair);
        }
    }
    if driver == "sqlServer" {
        for part in rest.split(';').skip(1) {
            push_jdbc_option(&mut options, part);
        }
    }
    Some(JdbcEndpoint {
        driver: driver.to_owned(),
        host: Some(host),
        port,
        database,
        options,
    })
}

pub fn push_jdbc_option(options: &mut Vec<(String, String)>, pair: &str) {
    let pair = pair.trim();
    if pair.is_empty() {
        return;
    }
    let Some((key, value)) = pair.split_once('=') else {
        return;
    };
    let key = percent_decode(key.trim());
    let value = percent_decode(value.trim());
    if key.is_empty()
        || key.len() > 256
        || value.len() > 16_384
        || key.contains('\0')
        || value.contains('\0')
        || options.len() >= 64
    {
        return;
    }
    let lower = key.to_ascii_lowercase();
    let sensitive = ["password", "passwd", "pwd", "token", "secret", "credential"]
        .iter()
        .any(|needle| lower.contains(needle));
    let identity = matches!(
        lower.as_str(),
        "user" | "username" | "database" | "databasename"
    );
    if sensitive || identity {
        return;
    }
    if options
        .iter()
        .any(|(existing, _)| existing.eq_ignore_ascii_case(&key))
    {
        return;
    }
    options.push((key, value));
}

/// 只保留宿主数据源认识的连接参数。
///
/// JDBC URL 里的 `useSSL`、`serverTimezone`、`characterEncoding` 等是 JDBC 驱动自己的参数，
/// 宿主把它们当成数据库会话变量执行（MySQL 会 `SET SESSION useSSL = ...`），
/// 连接会直接失败，所以原生驱动只保留白名单内的连接选项。
pub fn host_safe_options(driver: &str, options: Vec<(String, String)>) -> Vec<(String, String)> {
    if driver.eq_ignore_ascii_case("jdbc") {
        return options;
    }
    const COMMON: &[&str] = &["statement_cache_capacity", "connect_timeout"];
    const ALLOWED: &[&str] = &["application_name", "timezone", "charset", "collation"];
    options
        .into_iter()
        .map(|(key, value)| {
            // 不写 schema 的表名在 `currentSchema` 里找，宿主的叫法是 `search_path`。
            if driver == "postgres" && key.eq_ignore_ascii_case("currentSchema") {
                ("search_path".to_owned(), value)
            } else {
                (key, value)
            }
        })
        .filter(|(key, _)| {
            let name = key.trim().replace('-', "_").to_ascii_lowercase();
            COMMON.contains(&name.as_str())
                || ALLOWED.contains(&name.as_str())
                // SQLite 的 mode 是 PRAGMA，宿主按 PRAGMA 下发，其他驱动不能放行。
                || (driver.eq_ignore_ascii_case("sqlite") && name == "mode")
                || (driver == "postgres" && name == "search_path")
        })
        .collect()
}

/// 配置要求加密连接时，给宿主一个写明加密方式的 URL；宿主只从 URL 里读这个设置，不给就是“能加密就加密，
/// 不行就明文，也不验证证书”。
///
/// URL 由拆开的各部分重新拼成，不含用户名和密码；加密方式本来就算在数据源 id 里。
pub fn tls_url(endpoint: &JdbcEndpoint) -> Option<String> {
    let option = |name: &str| {
        endpoint
            .options
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.to_ascii_lowercase().replace('-', "_"))
    };
    let on = |name: &str| option(name).is_some_and(|value| value.is_empty() || value == "true");
    let explicit = option("sslmode").and_then(|mode| {
        Some(match mode.as_str() {
            "require" | "required" | "trust" => "require",
            "verify_ca" => "verify-ca",
            "verify_full" | "verify_identity" => "verify-full",
            _ => return None,
        })
    });
    let (scheme, mode) = match endpoint.driver.as_str() {
        // 驱动的规则：只写 `useSSL=true` 时连不上加密还可以退回明文。
        "mysql" => (
            "mysql",
            match option("sslmode") {
                Some(_) => explicit,
                None if on("useSSL") && on("verifyServerCertificate") => Some("verify-ca"),
                None if on("requireSSL") && option("useSSL").as_deref() != Some("false") => {
                    Some("require")
                }
                None => None,
            },
        ),
        "postgres" => (
            "postgresql",
            match option("sslmode") {
                Some(_) => explicit,
                None if !on("ssl") => None,
                None if option("sslfactory")
                    .is_some_and(|factory| factory.ends_with("nonvalidatingfactory")) =>
                {
                    Some("require")
                }
                None => Some("verify-full"),
            },
        ),
        "sqlServer" => (
            "sqlserver",
            (option("encrypt").is_some_and(|value| value == "true" || value == "strict")
                && !on("trustServerCertificate"))
            .then_some("verify-full"),
        ),
        "clickhouse" => (
            "clickhouse",
            on("ssl").then(|| match option("sslmode").as_deref() {
                Some("none") => "require",
                _ => "verify-full",
            }),
        ),
        _ => return None,
    };
    let mode = mode?;
    let host = endpoint.host.as_deref()?;
    let mut url = format!("jdbc:{scheme}://");
    if host.contains(':') {
        url.push_str(&format!("[{host}]"));
    } else {
        url.push_str(&percent_encode(host));
    }
    if let Some(port) = endpoint.port {
        url.push_str(&format!(":{port}"));
    }
    let database = endpoint.database.as_deref().unwrap_or("");
    url.push_str(&format!("/{}?sslmode={mode}", percent_encode(database)));
    if let Some((_, file)) = endpoint
        .options
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("sslrootcert"))
    {
        url.push_str(&format!("&sslrootcert={}", percent_encode(file)));
    }
    Some(url)
}

pub fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn split_host_port(endpoint: &str) -> Option<(String, Option<u16>)> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() {
        return None;
    }
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if after.is_empty() {
            return Some((host.to_owned(), None));
        }
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host.to_owned(), Some(port)));
    }
    if let Some((host, port_str)) = endpoint.rsplit_once(':') {
        if host.is_empty() {
            return None;
        }
        // `root:密码/…` 的 `/` 没转义时，冒号后面是密码的开头，不是端口。
        return Some((host.to_owned(), Some(port_str.parse().ok()?)));
    }
    Some((endpoint.to_owned(), None))
}

#[cfg(test)]
#[path = "jdbc_tests.rs"]
mod tests;
