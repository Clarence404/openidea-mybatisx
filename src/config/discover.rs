//! 找出项目里的配置文件，得到能连的数据源。生产环境的不要。
use crate::config::entries::{
    DataSourceEntry, Expansion, credential, data_sources, druid_decrypts, expand_placeholders,
    is_encrypted, jdbc_kind,
};
use crate::config::formats::{parse_properties, parse_toml, parse_yaml_documents};
use crate::config::jdbc::{JdbcEndpoint, host_safe_options, parse_jdbc_url, tls_url};
use crate::config::profile::{
    active_profiles_from_values, config_profile, development_rank, doc_on_profile,
    document_activates_production, excludes_only_production, group_members, is_production_path,
    names_production, profile_expression_contains_production, profile_expression_matches,
};
use crate::project::paths::relative_path;
use openidea_plugin::{Error, PluginDataSource};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct SqlConfig {
    pub path: String,
    /// 一个文件里有几个数据源时，主数据源之外的那些的名字。
    name: Option<String>,
    pub source: PluginDataSource,
    pub password: Option<String>,
}

impl SqlConfig {
    /// 弹窗里用来区分配置的值：主数据源就是文件路径。
    pub fn key(&self) -> String {
        named_label(&self.path, self.name.as_deref())
    }
}

/// `application-dev.yml · slave`：文件里的第二个及以后的数据源带上自己的名字。
pub fn named_label(label: &str, name: Option<&str>) -> String {
    name.map_or_else(|| label.to_owned(), |name| format!("{label} · {name}"))
}

/// 校验配置文件列表，生产配置不会进入候选项。
pub fn ensure_configs(configs: &[SqlConfig]) -> Result<(), Error> {
    if configs.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到可用的非生产 Spring/MyBatis 数据源配置（不使用 prod、uat、pre、online 等生产或预发配置）",
            "No non-production Spring/MyBatis data source was found (production and staging ones such as prod, uat, pre and online are not used)"
        )));
    }
    Ok(())
}

pub const SOURCE_NAME_PREFIX: &str = "MyBatisX / ";

pub const IGNORED_DIRS: &[&str] = &[
    "target",
    "build",
    "out",
    "node_modules",
    ".git",
    ".gradle",
    ".idea",
    ".openidea",
    "dist",
    "bin",
    ".mvn",
    "coverage",
];

#[derive(Clone, Debug)]
pub struct ParsedConfigFile {
    path: String,
    directory: String,
    prefix: String,
    profile: Option<String>,
    /// 文件的各段，不含限定生产环境的。
    documents: Vec<BTreeMap<String, String>>,
    /// 不限定环境的那些段。
    shared: BTreeMap<String, String>,
    /// 单独用这个文件时的配置。
    values: BTreeMap<String, String>,
    production: bool,
    /// 文件里激活了生产环境。
    activates_production: bool,
}

/// 发现并解析非生产的 Spring/MyBatis 配置，并合并同目录的基础配置与 profile 配置。
pub fn discover_configs(project: &openidea_plugin::Project) -> Result<Vec<SqlConfig>, Error> {
    let mut paths = Vec::new();
    for pattern in [
        "**/application*.yml",
        "**/application*.yaml",
        "**/application*.properties",
        "**/application*.toml",
        "**/bootstrap*.yml",
        "**/bootstrap*.yaml",
        "**/bootstrap*.properties",
        "**/bootstrap*.toml",
    ] {
        paths.extend(project.find_files(pattern, 200)?);
    }
    paths.sort();
    paths.dedup();

    let project_root = project.root().unwrap_or_default();
    let mut parsed = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        // 只看项目里的部分：项目放在 `/work/release/` 下面，不代表它的配置都是生产。
        let relative = relative_path(&path, &project_root);
        if is_ignored_path(&relative)
            || is_production_path(&relative)
            || config_profile(&relative)
                .1
                .is_some_and(|profile| profile_expression_contains_production(&profile))
        {
            continue;
        }
        // 一个文件读不了（太大、编码不对、刚被删掉），别的照样用。
        let text = match project.read_file(&path) {
            Ok(text) => text,
            Err(error) => {
                skipped.push(tr!(
                    "读不了 {path}：{error}",
                    "Could not read {path}: {error}"
                ));
                continue;
            }
        };
        parsed.push(parse_config_file(&path, &relative, &text));
    }
    // Spring 把一个目录和它下面的 `config/` 一起读：一个公共文件激活了生产环境，别的公共文件也是生产在用的。
    let folder = |file: &ParsedConfigFile| {
        let directory = file.directory.as_str();
        directory
            .strip_suffix("/config")
            .unwrap_or(directory)
            .to_owned()
    };
    let production_folders: BTreeSet<_> = parsed
        .iter()
        .filter(|file| file.profile.is_none() && file.activates_production)
        .map(folder)
        .collect();
    parsed.retain(|file| {
        !file.production && (file.profile.is_some() || !production_folders.contains(&folder(file)))
    });

    let mut groups: BTreeMap<(String, String), Vec<ParsedConfigFile>> = BTreeMap::new();
    for file in parsed {
        groups
            .entry((file.directory.clone(), file.prefix.clone()))
            .or_default()
            .push(file);
    }

    let mut configs = Vec::new();
    let add = |path: &str,
               values: &BTreeMap<String, String>,
               profiles: &[String],
               configs: &mut Vec<SqlConfig>,
               skipped: &mut Vec<String>| {
        let relative = relative_path(path, &project_root);
        let mut label = module_qualified_name(&relative);
        if !profiles.is_empty() {
            label.push_str(&format!(" ({})", profiles.join(", ")));
        }
        for config in build_sql_configs(path, &relative, values, &label) {
            match config {
                Ok(config) => configs.push(config),
                Err(reason) => skipped.push(reason),
            }
        }
    };
    for (_, mut files) in groups {
        files.sort_by(|left, right| {
            left.profile
                .is_some()
                .cmp(&right.profile.is_some())
                .then_with(|| left.path.cmp(&right.path))
        });

        let mut base_values = BTreeMap::new();
        let mut base_path = None;
        for file in files.iter().filter(|file| file.profile.is_none()) {
            base_values.extend(file.values.clone());
            if base_path.is_none() {
                base_path = Some(file.path.clone());
            }
        }

        let mut profile_files: BTreeMap<String, Vec<&ParsedConfigFile>> = BTreeMap::new();
        for file in &files {
            if let Some(profile) = &file.profile {
                profile_files.entry(profile.clone()).or_default().push(file);
            }
        }

        let mut active_profiles = match active_profiles_from_values(&base_values) {
            Ok(profiles) => profiles,
            Err(reason) => {
                skipped.push(reason);
                continue;
            }
        };
        let members = group_members(&base_values, &active_profiles);
        // 单个文件已经判断过；`active: ${env:dev}` 和 `env: prod` 也可能分在两个公共文件里。
        if active_profiles
            .iter()
            .chain(&members)
            .any(|profile| profile_expression_contains_production(profile))
        {
            continue;
        }
        active_profiles.extend(
            members
                .into_iter()
                .filter(|member| profile_files.contains_key(member)),
        );

        for (profile, overrides) in &profile_files {
            let mut merged = BTreeMap::new();
            for file in files.iter().filter(|file| file.profile.is_none()) {
                // 公共文件里限定了别的环境的段不能带进来。
                merged.extend(file.values_for(std::slice::from_ref(profile)));
            }
            for file in overrides {
                merged.extend(file.values.clone());
            }
            if let Some(file) = overrides.first() {
                add(&file.path, &merged, &[], &mut configs, &mut skipped);
            }
        }

        if let Some(base_path) = base_path {
            if active_profiles.len() > 1 {
                let mut merged = base_values.clone();
                for profile in &active_profiles {
                    if let Some(files) = profile_files.get(profile) {
                        for file in files {
                            merged.extend(file.values.clone());
                        }
                    }
                }
                add(
                    &base_path,
                    &merged,
                    &active_profiles,
                    &mut configs,
                    &mut skipped,
                );
            } else if !active_profiles
                .iter()
                .any(|profile| profile_files.contains_key(profile))
            {
                add(&base_path, &base_values, &[], &mut configs, &mut skipped);
            }
        }
    }

    configs.sort_by_key(|config| {
        (
            !relative_path(&config.path, &project_root)
                .to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()) == "dev"),
            config.path.clone(),
        )
    });
    disambiguate_source_names(&mut configs);
    if configs.is_empty() && !skipped.is_empty() {
        return Err(Error::Invalid(tr!(
            "没有找到可用的非生产数据源配置：{}",
            "No usable non-production data source was found: {}",
            skipped.into_iter().take(3).collect::<Vec<_>>().join("；")
        )));
    }
    Ok(configs)
}

/// 当多模块存在同名配置文件时，为重名项补充模块前缀或相对路径，避免数据源名称冲突。
pub fn disambiguate_source_names(configs: &mut [SqlConfig]) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for config in configs.iter() {
        *counts.entry(config.source.name.clone()).or_insert(0) += 1;
    }
    let duplicated: BTreeSet<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    if duplicated.is_empty() {
        return;
    }
    for config in configs.iter_mut() {
        if duplicated.contains(&config.source.name) {
            let label = module_qualified_name(&config.path);
            config.source.name = plugin_source_name(&named_label(&label, config.name.as_deref()));
        }
    }
    let mut second_counts: BTreeMap<String, usize> = BTreeMap::new();
    for config in configs.iter() {
        *second_counts.entry(config.source.name.clone()).or_insert(0) += 1;
    }
    for config in configs.iter_mut() {
        if second_counts
            .get(&config.source.name)
            .is_some_and(|count| *count > 1)
        {
            config.source.name = plugin_source_name(&config.key());
        }
    }
}

/// 从路径中提取模块前缀与文件名，例如 `module-a/src/main/resources/application-dev.yml` -> `module-a/application-dev.yml`。
pub fn module_qualified_name(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let file_name = config_file_name(&normalized);
    if let Some((prefix, _)) = normalized.split_once("/src/") {
        let prefix = prefix.trim_matches('/');
        if !prefix.is_empty() {
            return format!("{prefix}/{file_name}");
        }
        return file_name.to_owned();
    }
    if normalized.starts_with("src/") {
        return file_name.to_owned();
    }
    normalized
}

pub fn plugin_source_name(label: &str) -> String {
    let mut name = format!("{SOURCE_NAME_PREFIX}{label}");
    if name.len() <= 256 {
        return name;
    }
    let suffix = format!("…{}", short_hash(label));
    let limit = 256usize.saturating_sub(suffix.len());
    let mut end = 0;
    for (index, ch) in name.char_indices() {
        if index + ch.len_utf8() > limit {
            break;
        }
        end = index + ch.len_utf8();
    }
    name.truncate(end);
    name.push_str(&suffix);
    name
}

pub fn short_hash(text: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:08x}")
}

pub fn is_ignored_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .any(|part| IGNORED_DIRS.contains(&part.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
pub fn parse_config(path: &str, text: &str) -> Option<SqlConfig> {
    let file = parse_config_file(path, path, text);
    if file.production {
        return None;
    }
    build_sql_configs(path, path, &file.values, &module_qualified_name(path))
        .into_iter()
        .find_map(Result::ok)
}

pub fn parse_config_file(path: &str, relative: &str, text: &str) -> ParsedConfigFile {
    let (prefix, profile) = config_profile(path);
    // Windows 的编辑器可能在开头写 BOM，留着的话第一个键认不出来。
    let mut documents = parse_config_documents(path, text.trim_start_matches('\u{feff}'));
    // 限定云平台的段在开发机上不生效，里面多半是生产的地址。
    documents.retain(|document| {
        !["on-cloud-platform", "oncloudplatform"]
            .iter()
            .any(|key| document.contains_key(&format!("spring.config.activate.{key}")))
    });
    // 占位符引用的属性可能写在同一个文件的公共部分：`active: ${env}`、`env: prod`。
    let mut shared = BTreeMap::new();
    for document in &documents {
        if doc_on_profile(document).is_none() {
            shared.extend(document.clone());
        }
    }
    // 限定生产环境的段整段不要；限定条件解析不了时不能判断，也不要。
    let count = documents.len();
    documents.retain(|document| {
        doc_on_profile(document).is_none_or(|expression| {
            expand_placeholders(&expression, &shared)
                .is_ok_and(|expression| !profile_expression_contains_production(&expression))
        })
    });
    let has_production_document = documents.len() < count;

    let active_profiles = active_profiles_from_values(&shared);
    let activates_production = documents
        .iter()
        .any(|document| document_activates_production(document, &shared))
        || active_profiles.as_ref().map_or(true, |profiles| {
            group_members(&shared, profiles)
                .iter()
                .any(|profile| profile_expression_contains_production(profile))
        });

    let mut wanted = active_profiles.unwrap_or_default();
    wanted.extend(profile.clone());
    let (mut values, mut selected) = merge_documents(&documents, &shared, |expression| {
        // 什么都没激活时，`!prod` 的段照样用：被它换掉的数据源只有生产在用。
        // `!dev` 也成立，但不激活 dev 的多半是生产。
        excludes_only_production(expression)
            || (!wanted.is_empty() && profile_expression_matches(expression, &wanted))
    });
    // 不知道激活哪个环境，公共部分又没有数据源（或者混着生产的段）：只取一个环境的，优先 dev。
    // 几个环境合在一起会变成最后一段说了算。
    if wanted.is_empty() && (has_production_document || data_sources(&values).is_empty()) {
        let chosen = documents
            .iter()
            .filter_map(doc_on_profile)
            .filter_map(|expression| expand_placeholders(&expression, &shared).ok())
            .filter_map(|expression| Some((development_rank(&expression)?, expression)))
            .min_by_key(|(rank, _)| *rank);
        if let Some((_, chosen)) = chosen {
            (values, selected) = merge_documents(&documents, &shared, |expression| {
                expression == chosen || excludes_only_production(expression)
            });
        }
    }
    let production = is_production_path(relative)
        || profile
            .as_deref()
            .is_some_and(profile_expression_contains_production)
        || activates_production
        // 有生产的段，又没有写明是哪个开发环境的段：公共部分很可能就是生产在用的。
        || (has_production_document && !selected && profile.is_none());
    ParsedConfigFile {
        path: path.to_owned(),
        directory: normalized_parent(path),
        prefix: prefix.to_owned(),
        profile,
        documents,
        shared,
        values,
        production,
        activates_production,
    }
}

impl ParsedConfigFile {
    /// 激活 `profiles` 时的配置。
    fn values_for(&self, profiles: &[String]) -> BTreeMap<String, String> {
        merge_documents(&self.documents, &self.shared, |expression| {
            profile_expression_matches(expression, profiles)
        })
        .0
    }
}

/// 公共的段加上符合条件的段，后面的盖前面的；同时返回有没有符合条件的段。
pub fn merge_documents(
    documents: &[BTreeMap<String, String>],
    shared: &BTreeMap<String, String>,
    wanted: impl Fn(&str) -> bool,
) -> (BTreeMap<String, String>, bool) {
    let mut values = BTreeMap::new();
    let mut found = false;
    for document in documents {
        if let Some(expression) = doc_on_profile(document) {
            if !expand_placeholders(&expression, shared).is_ok_and(|expression| wanted(&expression))
            {
                continue;
            }
            found = true;
        }
        values.extend(document.clone());
    }
    (values, found)
}

pub fn normalized_parent(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .rsplit_once('/')
        .map(|(directory, _)| directory.to_owned())
        .unwrap_or_default()
}

pub fn parse_config_documents(path: &str, text: &str) -> Vec<BTreeMap<String, String>> {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "properties" => property_documents(text)
            .iter()
            .map(|document| parse_properties(document))
            .collect(),
        "toml" => vec![parse_toml(text)],
        _ => parse_yaml_documents(text),
    }
}

/// properties 也能分段，用 `#---` 或 `!---` 隔开，每段可以限定环境。
pub fn property_documents(text: &str) -> Vec<String> {
    let mut documents = vec![String::new()];
    for line in text.lines() {
        if matches!(line.trim(), "#---" | "!---") {
            documents.push(String::new());
        } else if let Some(current) = documents.last_mut() {
            current.push_str(line);
            current.push('\n');
        }
    }
    documents
}

/// 键的值；列表可能逐项写成 `key[0]`、`key[1]`。
pub fn listed_value(values: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let items: Vec<_> = values
        .iter()
        .filter(|(name, _)| {
            name.strip_prefix(key)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('['))
        })
        .map(|(_, value)| value.as_str())
        .collect();
    (!items.is_empty()).then(|| items.join(","))
}

/// 文件里的数据源，一个一个建；主数据源在最前，名字和以前一样，别的带上自己的名字。
pub fn build_sql_configs(
    path: &str,
    source_key: &str,
    values: &BTreeMap<String, String>,
    label: &str,
) -> Vec<Result<SqlConfig, String>> {
    data_sources(values)
        .into_iter()
        .enumerate()
        .map(|(index, entry)| build_sql_config(path, source_key, values, label, &entry, index == 0))
        .collect()
}

pub fn build_sql_config(
    path: &str,
    source_key: &str,
    values: &BTreeMap<String, String>,
    label: &str,
    entry: &DataSourceEntry,
    primary: bool,
) -> Result<SqlConfig, String> {
    if is_encrypted(&entry.url) {
        return Err(tr!(
            "{path} 的 JDBC URL 是加密的",
            "The JDBC URL in {path} is encrypted"
        ));
    }
    let mut expansion = Expansion::new(values);
    let url = expansion.expand(&entry.url).map_err(|variable| {
        tr!(
            "{path} 的 JDBC URL 包含无法解析的环境变量 ${{{variable}}}",
            "The JDBC URL in {path} uses ${{{variable}}}, which has no value"
        )
    })?;
    if let Some(name) = expansion
        .names
        .iter()
        .find(|name| names_production(name, true))
    {
        return Err(tr!(
            "{path} 的 JDBC URL 引用了生产环境的 ${{{name}}}，不使用",
            "The JDBC URL in {path} uses ${{{name}}} of a production environment, so it is left out"
        ));
    }
    let endpoint = parse_jdbc_url(&url).ok_or_else(|| {
        // URL 里可能写着密码，只说是哪种。
        let kind = jdbc_kind(&url);
        tr!(
            "{path} 的 JDBC URL 无法识别（{kind}）",
            "The JDBC URL in {path} is not recognized ({kind})"
        )
    })?;
    let username = credential(values, &entry.base, &["username", "user"], primary)
        .filter(|value| !is_encrypted(value))
        .map(|value| expand_placeholders(&value, values))
        .transpose()
        .map_err(|variable| {
            tr!(
                "{path} 的用户名包含无法解析的环境变量 ${{{variable}}}",
                "The user name in {path} uses ${{{variable}}}, which has no value"
            )
        })?
        .filter(|value| !value.is_empty());
    let password = credential(values, &entry.base, &["password"], primary)
        .and_then(|value| expand_placeholders(&value, values).ok())
        // 密文不是密码：发过去必然登录失败，还会盖掉用户在 IDE 里填的。
        .filter(|value| !value.is_empty() && !is_encrypted(value) && !druid_decrypts(values));
    let name = (!primary).then(|| entry.name.clone());
    // 每个数据源的 id 前缀不同，清理旧数据源时不会误删同一个文件里的另一个。
    let id_key = named_label(source_key, name.as_deref());
    let id = source_id(&id_key, &endpoint, username.as_deref());
    let source = PluginDataSource {
        id,
        name: plugin_source_name(&named_label(label, name.as_deref())),
        url: tls_url(&endpoint),
        options: host_safe_options(&endpoint.driver, endpoint.options),
        driver: endpoint.driver,
        host: endpoint.host,
        port: endpoint.port,
        database: endpoint.database,
        user: username,
    };
    Ok(SqlConfig {
        path: path.to_owned(),
        name,
        source,
        password,
    })
}

/// 从配置路径提取文件名，兼容正反斜杠分隔符。
pub fn config_file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// 同一个配置文件的数据源 id 的共同前缀；0.3.9 及以前直接用它作 id。
pub fn source_id_prefix(path: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("mybatisx-sql-{hash:016x}")
}

/// 数据源 id：配置路径加上连接目标的 SHA-256，不含密码。
///
/// 宿主按 id 保存密码。驱动、地址、端口、库、用户或任何连接参数（包括加密方式，也包括不会下发给宿主的）
/// 变了就换一个 id，旧密码不会发给新的目标。
pub fn source_id(path: &str, endpoint: &JdbcEndpoint, user: Option<&str>) -> String {
    let mut options = endpoint.options.clone();
    options.sort();
    let target = json!([
        endpoint.driver,
        endpoint.host,
        endpoint.port,
        endpoint.database,
        user,
        options,
    ]);
    format!(
        "{}-{}",
        source_id_prefix(path),
        sha256_hex(&target.to_string())
    )
}

pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[path = "discover_tests.rs"]
mod tests;
