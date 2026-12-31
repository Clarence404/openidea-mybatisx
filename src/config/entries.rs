//! 配置里写了哪些数据源，占位符和密码怎么取。
use crate::config::jdbc::strip_prefix_ignore_ascii_case;
use crate::config::profile::names_production;
use std::collections::BTreeMap;

/// jasypt 的 `ENC(…)`、Spring Cloud Config 的 `{cipher}…`。
pub fn is_encrypted(value: &str) -> bool {
    let value = value.trim();
    (value.starts_with("ENC(") && value.ends_with(')')) || value.starts_with("{cipher}")
}

/// Druid 的 `connection-properties: config.decrypt=true`，这时写的密码也是密文。
pub fn druid_decrypts(values: &BTreeMap<String, String>) -> bool {
    values.iter().any(|(key, value)| {
        (key.ends_with(".connection-properties") || key.ends_with(".connectionproperties"))
            && value.replace(' ', "").contains("config.decrypt=true")
    })
}

/// `jdbc:dm`：只取类型，地址和参数里可能有密码。
pub fn jdbc_kind(url: &str) -> String {
    let kind: String = strip_prefix_ignore_ascii_case(url.trim(), "jdbc:")
        .unwrap_or("")
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
        .take(32)
        .collect();
    format!("jdbc:{kind}")
}

/// 配置里的一个数据源。
#[derive(Clone, Debug)]
pub struct DataSourceEntry {
    /// `slave`；没有名字的是空串。
    pub name: String,
    /// 用户名、密码所在的前缀，例如 `spring.datasource.dynamic.datasource.slave`。
    pub base: String,
    pub url: String,
}

/// 没有名字的数据源可以写在这些前缀下，按优先级。
pub const DEFAULT_SOURCES: &[&str] = &["spring.datasource", "datasource", "db"];

/// 连接池自己的配置，和外层写的是同一个数据源，优先于外层的。
pub const POOLS: &[&str] = &["druid", "hikari", "dbcp2", "tomcat"];

/// 列表里的一项把名字写在里面：`- name: slave`。
pub const ITEM_NAMES: &[&str] = &["name", "key", "id", "code", "env", "profile"];

/// 配置里的全部数据源，主数据源在最前，名字是生产环境的不要。
pub fn data_sources(values: &BTreeMap<String, String>) -> Vec<DataSourceEntry> {
    let mut urls: BTreeMap<&str, (bool, &str)> = BTreeMap::new();
    for (key, url) in values.iter().filter(|(_, url)| !url.is_empty()) {
        let Some(prefix) = [".url", ".jdbc-url", ".jdbcurl"]
            .iter()
            .find_map(|suffix| key.strip_suffix(suffix))
        else {
            continue;
        };
        let (base, pooled) = match prefix.rsplit_once('.') {
            Some((base, pool)) if POOLS.contains(&pool) => (base, true),
            _ => (prefix, false),
        };
        if !DEFAULT_SOURCES.contains(&base)
            && (!base.contains("datasource") || names_production(base, true))
        {
            continue;
        }
        if item_names(values, base).any(|name| names_production(&name.to_lowercase(), true)) {
            continue;
        }
        let entry = urls.entry(base).or_insert((pooled, url));
        if pooled && !entry.0 {
            *entry = (true, url);
        }
    }

    let mut out = Vec::new();
    // 几种没有名字的写法只会用到一个。
    let default = DEFAULT_SOURCES
        .iter()
        .find(|base| urls.contains_key(**base));
    for (base, (_, url)) in &urls {
        if DEFAULT_SOURCES.contains(base) && Some(base) != default {
            continue;
        }
        out.push(DataSourceEntry {
            name: item_names(values, base)
                .next()
                .map_or_else(|| data_source_name(base), str::to_owned),
            base: (*base).to_owned(),
            url: (*url).to_owned(),
        });
    }
    // 不同前缀下重名的，用完整前缀区分。
    let names: Vec<_> = out.iter().map(|entry| entry.name.clone()).collect();
    for entry in &mut out {
        if names.iter().filter(|name| **name == entry.name).count() > 1 {
            entry.name.clone_from(&entry.base);
        }
    }
    // 主数据源：没有名字的那个，其次是 `primary` 指定的（默认叫 master），再没有就取第一个。
    let primary = values
        .get("spring.datasource.dynamic.primary")
        .and_then(|name| expand_placeholders(name, values).ok())
        .map_or_else(|| "master".to_owned(), |name| name.to_ascii_lowercase());
    out.sort_by_key(|entry| {
        if DEFAULT_SOURCES.contains(&entry.base.as_str()) {
            0
        } else if entry.base.split('.').any(|part| part == primary) {
            1
        } else {
            2
        }
    });
    out
}

/// 列表里的一项（`list[0]`）自己写的名字。
pub fn item_names<'a>(
    values: &'a BTreeMap<String, String>,
    base: &'a str,
) -> impl Iterator<Item = &'a str> {
    ITEM_NAMES
        .iter()
        .filter(move |_| base.ends_with(']'))
        .filter_map(move |key| values.get(&format!("{base}.{key}")))
        .map(String::as_str)
        .filter(|name| !name.is_empty())
}

/// `spring.datasource.dynamic.datasource.slave`、`spring.datasource.druid.slave` 都叫 `slave`。
pub fn data_source_name(base: &str) -> String {
    let parts: Vec<_> = base
        .split('.')
        .filter(|part| !POOLS.contains(part))
        .collect();
    let is_source = |part: &&str| matches!(*part, "datasource" | "datasources");
    let name = match parts.iter().rposition(is_source) {
        // `order.datasource` 的名字写在前面。
        Some(at) if at > 0 && at + 1 == parts.len() => &parts[..at],
        Some(at) => &parts[at + 1..],
        None => &parts[..],
    };
    name.join(".")
}

/// 数据源的用户名或密码：先看它自己和连接池下面写的；写了但是空的，就是没有。
///
/// 只有主数据源可以用外层没有名字的那份；别的数据源是另一台服务器，不能把主数据源的密码发过去。
pub fn credential(
    values: &BTreeMap<String, String>,
    base: &str,
    names: &[&str],
    primary: bool,
) -> Option<String> {
    let outer = DEFAULT_SOURCES.iter().copied().filter(|outer| {
        let inside = base.strip_prefix(outer);
        primary && inside.is_some_and(|rest| rest.starts_with('.'))
    });
    let given = std::iter::once(base).chain(outer).find_map(|base| {
        let pools = POOLS.iter().map(|pool| format!("{base}.{pool}"));
        let given: Vec<_> = pools
            .chain([base.to_owned()])
            .flat_map(|prefix| names.iter().map(move |name| format!("{prefix}.{name}")))
            .filter_map(|key| values.get(&key))
            .collect();
        (!given.is_empty()).then_some(given)
    })?;
    given.into_iter().find(|value| !value.is_empty()).cloned()
}

/// 展开 `${name:default}`：先找配置里的同名属性，没有再用默认值；都没有时返回名字。
pub fn expand_placeholders(
    value: &str,
    values: &BTreeMap<String, String>,
) -> Result<String, String> {
    Expansion::new(values).expand(value)
}

pub struct Expansion<'a> {
    values: &'a BTreeMap<String, String>,
    /// 属性互相引用成环，或层层翻倍时到此为止。
    budget: u32,
    /// 引用过的名字，小写。
    pub names: Vec<String>,
}

impl<'a> Expansion<'a> {
    pub fn new(values: &'a BTreeMap<String, String>) -> Self {
        Self {
            values,
            budget: 256,
            names: Vec::new(),
        }
    }

    pub fn expand(&mut self, value: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = value;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = find_placeholder_end(after) else {
                // 没有闭合：后面可能跟着密码，只报名字。
                let is_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
                return Err(after.split(|c| !is_name(c)).next().unwrap_or("").to_owned());
            };
            let expression = &after[..end];
            let (name, default) = split_placeholder_expression(expression);
            self.budget = self
                .budget
                .checked_sub(1)
                .ok_or_else(|| name.trim().to_owned())?;
            let key = self.expand(name)?.trim().to_ascii_lowercase();
            self.names.push(key.clone());
            match (self.values.get(&key), default) {
                (Some(value), _) => out.push_str(&self.expand(value)?),
                (None, Some(default)) => out.push_str(&self.expand(default)?),
                (None, None) => return Err(name.trim().to_owned()),
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

pub fn find_placeholder_end(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = 0;
    while index < text.len() {
        if text[index..].starts_with("${") {
            depth += 1;
            index += 2;
            continue;
        }
        if text[index..].starts_with('}') {
            if depth == 0 {
                return Some(index);
            }
            depth -= 1;
            index += 1;
            continue;
        }
        index += text[index..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

pub fn split_placeholder_expression(expression: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut index = 0;
    while index < expression.len() {
        if expression[index..].starts_with("${") {
            depth += 1;
            index += 2;
            continue;
        }
        if expression[index..].starts_with('}') {
            depth = depth.saturating_sub(1);
            index += 1;
            continue;
        }
        if depth == 0 && expression[index..].starts_with(':') {
            return (&expression[..index], Some(&expression[index + 1..]));
        }
        index += expression[index..].chars().next().map_or(1, char::len_utf8);
    }
    (expression, None)
}
