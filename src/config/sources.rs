//! 可以选的数据源：OpenIDEA 里已经有的，和配置文件里写着的。
use openidea_plugin::ConnectedDataSource;
use openidea_plugin::Error;
use openidea_plugin::PluginDataSource;
use openidea_plugin::Project;
use std::collections::BTreeMap;

/// 工程里的一个数据源，以及它此刻是否连着。
#[derive(Clone, Debug)]
pub struct SourceChoice {
    pub source: ConnectedDataSource,
    pub connected: bool,
}

/// 工程的数据源：连接过的，再加上项目配置文件（`application-dev.yml` 等）里写着、还没连接过的。
///
/// 只列出来，连不连由用户点。
pub fn data_source_choices(project: &Project) -> Vec<SourceChoice> {
    let mut out = registered_sources(project);
    let targets = plugin_source_ids(
        &project
            .read_file(".openidea/data-sources.toml")
            .unwrap_or_default(),
    );
    for (target, source) in crate::config::connect::config_sources(project) {
        let choice = SourceChoice {
            source,
            connected: false,
        };
        match out.iter_mut().find(|c| c.source.name == choice.source.name) {
            None => out.push(choice),
            // 连着的是配置改动前的服务器：换成新的，要用户重新连接，不能把查询发到旧的上。
            Some(old) => {
                if targets
                    .get(&old.source.source_id)
                    .is_some_and(|connected| *connected != target)
                {
                    *old = choice;
                }
            }
        }
    }
    out
}

/// `.openidea/data-sources.toml` 里每个数据源自己的字段。
pub fn source_tables(text: &str) -> impl Iterator<Item = BTreeMap<String, String>> {
    text.split("[[data-source]]").skip(1).map(|table| {
        // 后面的 `[data-source.options]` 是子表，字段不能混进来。
        let own = table.split("\n[").next().unwrap_or("");
        own.lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.trim().to_owned(), toml_string(value.trim())))
            .collect()
    })
}

/// 插件自己建的数据源：宿主的 id 对应插件给的 id。
pub fn plugin_source_ids(text: &str) -> BTreeMap<String, String> {
    source_tables(text)
        .filter_map(|mut table| Some((table.remove("id")?, table.remove("pluginSourceId")?)))
        .collect()
}

/// 插件按 `source` 建的数据源现在连着时，它在宿主里的 id。
///
/// 用户可以在 IDE 里改它的地址，插件给的 id 不会变，所以地址也要比：弹窗里显示哪个库，就只能用哪个库。
pub fn live_source(project: &Project, source: &PluginDataSource) -> Result<Option<String>, Error> {
    let port = source.port.map(|port| port.to_string());
    let target = [
        ("pluginSourceId", Some(source.id.as_str())),
        ("host", source.host.as_deref().or(Some("localhost"))),
        ("port", port.as_deref()),
        ("database", source.database.as_deref()),
        ("url", source.url.as_deref()),
    ];
    let same = |table: &BTreeMap<String, String>| {
        target.iter().all(|(key, value)| {
            let written = table.get(*key).map_or("", String::as_str);
            written == value.unwrap_or("")
        })
    };
    let text = project
        .read_file(".openidea/data-sources.toml")
        .unwrap_or_default();
    let id = source_tables(&text).find(same);
    let Some(id) = id.and_then(|mut table| table.remove("id")) else {
        return Ok(None);
    };
    let connected = project.connected_data_sources()?;
    Ok(connected
        .iter()
        .any(|source| source.source_id == id)
        .then_some(id))
}

/// 已连接的在前，再加上 `.openidea` 里登记了但还没连接的。
///
/// 配置文件不含密码。没连接的读不了表结构，由页面提示用户连接，这里不自动连。
pub fn registered_sources(project: &Project) -> Vec<SourceChoice> {
    let mut out: Vec<_> = project
        .connected_data_sources()
        .unwrap_or_default()
        .into_iter()
        .map(|source| SourceChoice {
            source,
            connected: true,
        })
        .collect();
    let text = project
        .read_file(".openidea/data-sources.toml")
        .unwrap_or_default();
    for source in parse_data_sources(&text) {
        if !out.iter().any(|c| c.source.source_id == source.source_id) {
            out.push(SourceChoice {
                source,
                connected: false,
            });
        }
    }
    out
}

/// 已经连接、可以直接读表结构的数据源。
pub fn connected_data_sources(project: &Project) -> Vec<ConnectedDataSource> {
    registered_sources(project)
        .into_iter()
        .filter(|choice| choice.connected)
        .map(|choice| choice.source)
        .collect()
}

pub fn parse_data_sources(text: &str) -> Vec<ConnectedDataSource> {
    let mut sources = Vec::new();
    let mut current = ConnectedDataSource::default();
    for line in text.lines() {
        let line = line.trim();
        if line == "[[data-source]]" {
            push_source(&mut sources, std::mem::take(&mut current));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = toml_string(value.trim());
        match key.trim() {
            "id" => current.source_id = value,
            "name" => current.name = value,
            "driver" => current.driver = value,
            "database" => current.database = (!value.is_empty()).then_some(value),
            _ => {}
        }
    }
    push_source(&mut sources, current);
    sources
}

pub fn push_source(sources: &mut Vec<ConnectedDataSource>, source: ConnectedDataSource) {
    // 自定义 JDBC（例如达梦）不在宿主数据库 API 的支持范围内，避免给出必然失败的选项。
    if !source.source_id.is_empty()
        && matches!(
            source.driver.to_ascii_lowercase().as_str(),
            "mysql"
                | "mariadb"
                | "postgres"
                | "postgresql"
                | "oracle"
                | "sqlserver"
                | "clickhouse"
                | "sqlite"
        )
    {
        sources.push(source);
    }
}

pub fn toml_string(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use super::parse_data_sources;

    #[test]
    fn parses_data_sources_driver_case_insensitively() {
        let toml = concat!(
            "[[data-source]]\n",
            "id = \"s1\"\n",
            "name = \"mssql-dev\"\n",
            "driver = \"sqlServer\"\n",
            "database = \"app\"\n",
        );
        let sources = parse_data_sources(toml);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_id, "s1");
        assert_eq!(sources[0].driver, "sqlServer");
    }
}
