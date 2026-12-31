//! 环境：哪个文件、哪一段是给哪个环境用的，是不是生产。
use crate::config::discover::{config_file_name, listed_value};
use crate::config::entries::expand_placeholders;
use std::collections::BTreeMap;

/// 环境名是这些时按生产处理：数据是真的，或者和生产共用。
pub const PRODUCTION_ENVIRONMENTS: &[&str] = &[
    "release",
    "online",
    "live",
    "pro",
    "pre",
    "stg",
    "stage",
    "staging",
    "gray",
    "grey",
    "formal",
    "official",
    "shengchan",
    "zhengshi",
    "yufa",
];

/// 放配置或部署文件的目录，里面的目录名是环境。
pub const CONFIG_DIRS: &[&str] = &[
    "resources",
    "config",
    "configs",
    "conf",
    "profile",
    "profiles",
    "env",
    "envs",
    "deploy",
    "docker",
    "k8s",
];

pub fn is_production_path(path: &str) -> bool {
    let path = path.replace('\\', "/").to_lowercase();
    // `online`、`pre` 也可能是业务名：`src` 前面的是模块，在放配置的目录里才当环境名。
    let modules = path
        .rsplit_once("/src/")
        .map_or(0, |(modules, _)| modules.split('/').count());
    let mut in_config_dir = false;
    path.split('/').enumerate().any(|(at, name)| {
        let words = || name.split(|ch: char| !ch.is_ascii_alphanumeric());
        // `resources-online`、`src/main/online` 是环境，`online-edu/config` 是业务。
        let folder = at >= modules;
        in_config_dir |= CONFIG_DIRS.contains(&name)
            || (folder && words().any(|word| CONFIG_DIRS.contains(&word)));
        let environment = in_config_dir || (folder && words().count() == 1);
        name == "release" || names_production(name, environment)
    })
}

/// 小写的名字里有没有生产环境：`hc-prod`、`app_online`。`non-prod` 不算。
pub fn names_production(name: &str, environment: bool) -> bool {
    if contains_production_word(name) {
        return true;
    }
    let mut previous = "";
    name.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|token| {
            let production = previous != "non" && is_production_token(token, environment);
            previous = token;
            production
        })
}

/// 小写的单词是不是生产环境名。`environment` 表示这个位置写的就是环境名，可以按更宽的名单判断。
pub fn is_production_token(token: &str, environment: bool) -> bool {
    // prod1、prod01 是同一个环境的不同机房或分组。
    let name = token.trim_end_matches(|c: char| c.is_ascii_digit());
    // hcprod、prodcn 算；product、producer 不算，production 算。
    let has_prod = name.match_indices("prod").any(|(at, prod)| {
        let rest = &name[at + prod.len()..];
        !name[..at].ends_with("non") && (!rest.starts_with("uc") || rest.starts_with("uction"))
    });
    has_prod
        || name.starts_with("uat")
        || name.ends_with("uat")
        || name.starts_with("prd")
        || name.ends_with("prd")
        || (environment && PRODUCTION_ENVIRONMENTS.contains(&name))
}

pub fn contains_production_word(text: &str) -> bool {
    [
        "\u{751f}\u{4ea7}", // 生产
        "\u{7ebf}\u{4e0a}", // 线上
        "\u{6b63}\u{5f0f}", // 正式
        "\u{9884}\u{53d1}", // 预发
    ]
    .iter()
    .any(|word| text.contains(word))
}

/// 限定或激活环境的表达式里有没有生产环境，`!prod` 不算。
pub fn profile_expression_contains_production(expression: &str) -> bool {
    let lower = expression.to_lowercase();
    if contains_production_word(&lower) {
        return true;
    }
    let mut rest = lower.as_str();
    let mut negated = false;
    while let Some(ch) = rest.chars().next() {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .unwrap_or(rest.len());
        if end == 0 {
            negated = ch == '!' || (negated && ch.is_whitespace());
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        let name = &rest[..end];
        // 整个环境名就叫 product 时多半指生产环境；`product-service` 是业务名。
        if !negated && (name == "product" || names_production(name, true)) {
            return true;
        }
        negated = false;
        rest = &rest[end..];
    }
    false
}

/// `application-dev.yml` 分成 `application` 和 `dev`。
pub fn config_profile(path: &str) -> (&'static str, Option<String>) {
    let file_name = config_file_name(path).to_lowercase();
    let file_stem = file_name
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem);
    for prefix in ["application", "bootstrap"] {
        if let Some(rest) = file_stem.strip_prefix(prefix) {
            if rest.is_empty() {
                return (prefix, None);
            }
            if let Some(profile) = rest.strip_prefix('-') {
                return (prefix, Some(profile.to_owned()));
            }
        }
    }
    ("", None)
}

/// 限定的环境像不像开发用的，越小越像；`!dev` 这种除了 dev 都算的，不能拿来用。
pub fn development_rank(expression: &str) -> Option<usize> {
    let expression = expression.to_lowercase();
    if let Some((_, negated)) = expression.split_once('!') {
        return profile_expression_contains_production(negated).then_some(4);
    }
    let names = ["dev", "local", "test"];
    Some(
        names
            .iter()
            .position(|name| expression.contains(name))
            .unwrap_or(names.len()),
    )
}

pub fn document_activates_production(
    values: &BTreeMap<String, String>,
    shared: &BTreeMap<String, String>,
) -> bool {
    let mut lookup = shared.clone();
    lookup.extend(values.clone());
    // `spring: {profiles: {active: prod}}` 这种写在一行的没有拆开，里面提到生产就不用。
    let inline = ["spring", "spring.config", "spring.config.activate"]
        .iter()
        .filter_map(|key| values.get(*key))
        .any(|value| value.starts_with('{') && profile_expression_contains_production(value));
    let imports = listed_value(values, "spring.config.import");
    if inline || imports.is_some_and(|files| profile_expression_contains_production(&files)) {
        return true;
    }
    [
        "spring.profiles.active",
        "spring.profiles.include",
        "spring.profiles.default",
    ]
    .iter()
    .filter_map(|key| listed_value(values, key))
    // 无法解析激活环境时不能判断是否生产环境，按生产配置排除。
    .any(|value| {
        expand_placeholders(&value, &lookup).map_or(true, |expanded| {
            profile_expression_contains_production(&expanded)
        })
    })
}

/// `spring.profiles.group.dev: devdb,devmq`：激活 dev 时一起激活的环境，不含 `profiles` 本身。
pub fn group_members(values: &BTreeMap<String, String>, profiles: &[String]) -> Vec<String> {
    let mut known = profiles.to_vec();
    let mut at = 0;
    while let Some(profile) = known.get(at) {
        let key = format!("spring.profiles.group.{profile}");
        at += 1;
        let Some(members) = listed_value(values, &key) else {
            continue;
        };
        for member in parse_profile_list(&members) {
            if !known.contains(&member) {
                known.push(member);
            }
        }
    }
    known.split_off(profiles.len())
}

pub fn doc_on_profile(values: &BTreeMap<String, String>) -> Option<String> {
    [
        "spring.config.activate.on-profile",
        "spring.config.activate.onprofile",
        "spring.profiles",
    ]
    .iter()
    .find_map(|key| listed_value(values, key).filter(|value| !value.is_empty()))
}

/// `!prod`、`!prod & !uat`：除了生产都成立。
pub fn excludes_only_production(expression: &str) -> bool {
    !expression.contains([',', '|', '('])
        && expression.to_lowercase().split('&').all(|term| {
            let name = term.trim().strip_prefix('!');
            name.is_some_and(|name| names_production(name, true))
        })
}

pub fn active_profiles_from_values(
    values: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut profiles = Vec::new();
    for key in ["spring.profiles.active", "spring.profiles.include"] {
        let Some(value) = listed_value(values, key) else {
            continue;
        };
        let expanded = expand_placeholders(&value, values).map_err(|variable| {
            tr!(
                "配置中的环境变量 ${{{variable}}} 无法解析",
                "The environment variable ${{{variable}}} in the configuration has no value"
            )
        })?;
        for profile in parse_profile_list(&expanded) {
            if !profiles.contains(&profile) {
                profiles.push(profile);
            }
        }
    }
    Ok(profiles)
}

pub fn parse_profile_list(value: &str) -> Vec<String> {
    let mut profiles = Vec::new();
    let mut token = String::new();
    for ch in value.chars().chain(std::iter::once(',')) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            token.push(ch.to_ascii_lowercase());
        } else if !token.is_empty() {
            profiles.push(std::mem::take(&mut token));
        }
    }
    profiles
}

pub fn profile_expression_matches(expression: &str, active_profiles: &[String]) -> bool {
    let trimmed = expression.trim();
    if let Some(negated) = trimmed.strip_prefix('!') {
        let negated_profiles = parse_profile_list(negated);
        return !active_profiles
            .iter()
            .any(|profile| negated_profiles.contains(profile));
    }
    let profiles = parse_profile_list(trimmed);
    profiles
        .iter()
        .any(|profile| active_profiles.contains(profile))
}
