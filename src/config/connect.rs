//! 把配置里的数据源交给宿主，并连上。
use crate::config::discover::{SOURCE_NAME_PREFIX, SqlConfig, discover_configs, sha256_hex};
use openidea_plugin::{ConnectedDataSource, Error, Invocation, PluginDataSource, host};
use std::collections::BTreeSet;

/// 删除同一个配置文件以前的数据源，连同宿主保存的密码。
pub fn remove_replaced_sources(host: &impl SourceHost, config: &SqlConfig) -> Result<(), Error> {
    let id = &config.source.id;
    let Some((prefix, _)) = id.rsplit_once('-') else {
        return Ok(());
    };
    for old in host.owned_sources()? {
        let same_file = old
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'));
        if same_file && old != *id {
            match host.remove(&old) {
                // 另一个窗口已经删掉了。
                Ok(()) | Err(Error::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// 连接时用到的宿主数据源接口；测试里换成按 id 保存密码的假宿主。
pub trait SourceHost {
    fn owned_sources(&self) -> Result<Vec<String>, Error>;
    fn upsert(&self, config: &SqlConfig) -> Result<(), Error>;
    fn remove(&self, id: &str) -> Result<(), Error>;
    fn set_credential(&self, id: &str, password: &str) -> Result<(), Error>;
    /// 上次用 `set_credential` 存的是不是这个密码。之后用户可能在 IDE 里填了别的，宿主不会告诉我们。
    fn gave_credential(&self, id: &str, password: &str) -> bool;
    fn connect(&self, id: &str) -> Result<(), Error>;
    fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error>;
    /// 按 `source` 建的数据源连着时，它在宿主里的 id。
    fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error>;
}

impl SourceHost for openidea_plugin::Project {
    fn owned_sources(&self) -> Result<Vec<String>, Error> {
        self.data_sources()
    }
    fn upsert(&self, config: &SqlConfig) -> Result<(), Error> {
        upsert_config_source(self, config)
    }
    fn remove(&self, id: &str) -> Result<(), Error> {
        let _ = host::storage::delete(&credential_key(self, id));
        self.remove_data_source(id)
    }
    fn set_credential(&self, id: &str, password: &str) -> Result<(), Error> {
        self.set_data_source_credential(id, password)?;
        let _ = host::storage::set(&credential_key(self, id), &credential_note(id, password));
        Ok(())
    }
    fn gave_credential(&self, id: &str, password: &str) -> bool {
        let note = host::storage::get(&credential_key(self, id));
        note.is_ok_and(|note| note == Some(credential_note(id, password)))
    }
    fn connect(&self, id: &str) -> Result<(), Error> {
        self.connect_data_source(id)
    }
    fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
        self.connected_data_sources()
    }
    fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error> {
        crate::config::sources::live_source(self, source)
    }
}

/// 插件的存储不分项目，两个项目的同一个数据源 id 也可能一样。
pub fn credential_key(project: &openidea_plugin::Project, id: &str) -> String {
    let root = project.root().unwrap_or_default();
    format!("credential:{}", sha256_hex(&format!("{root}\n{id}")))
}

/// 只记摘要的 4 位：看得出密码变没变，推不出密码。
pub fn credential_note(id: &str, password: &str) -> String {
    sha256_hex(&format!("{id}\n{password}"))[..4].to_owned()
}

/// 配置里的密码，和上次存进宿主的一样时是 `None`：不能盖掉用户后来在 IDE 里填的。
pub fn new_password<'a>(
    host: &impl SourceHost,
    config: &'a SqlConfig,
) -> Result<Option<&'a str>, Error> {
    let id = &config.source.id;
    let Some(password) = config.password.as_deref() else {
        return Ok(None);
    };
    // 数据源被删掉时，宿主存的密码也一起没了。
    let kept = host.gave_credential(id, password) && host.owned_sources()?.contains(id);
    Ok((!kept).then_some(password))
}

/// 出错是因为连接断了，不是 SQL 有问题。等到超时的不算，重来只会再等一遍。
pub fn connection_is_gone(error: &Error) -> bool {
    match error {
        Error::Failed(message) => !message.contains("timed out"),
        // 刚查到它连着，用的时候已经断开。
        Error::Invalid(message) => message.starts_with("Connect the data source"),
        // `[1045] Access denied…`：连接池要补新连接，密码已经不对了。没有权限的报错不带错误码。
        Error::Denied(message) => message.starts_with('['),
        _ => false,
    }
}

/// 将配置写入宿主安全数据源并连接，密码不会进入日志或普通配置字段。
pub fn connect_config(host: &impl SourceHost, config: &SqlConfig) -> Result<String, Error> {
    let mut password = new_password(host, config)?;
    remove_replaced_sources(host, config)?;
    // 某些宿主版本在刚重建数据源后首次连接只刷新数据库树，认不出来时再连接一次即可完成握手。
    for _ in 0..2 {
        // 每次连接都同步插件数据源，用户从数据库工具窗口删除或停用后可以自动恢复。
        host.upsert(config)?;
        // 只存一次：第一次连接时用户可能已经在 IDE 里填了对的。
        if let Some(password) = password.take() {
            host.set_credential(&config.source.id, password)?;
        }
        // upsert 会让宿主断开旧连接；在同步完成后再拍快照，避免把已存在的插件连接错误排除。
        let before = host.connected()?;
        // 连接失败不重试：密码错了再试一次，账号可能被锁。
        host.connect(&config.source.id)?;
        let after = host.connected()?;
        if let Some(source_id) = match_connected_source(&before, &after, config) {
            return Ok(source_id);
        }
    }
    Err(Error::Invalid(tr!(
        "已连接插件数据源，但无法确认当前窗口中的宿主连接 ID：{}；为避免误用其他数据源，已停止执行",
        "Connected, but the connection could not be identified in this window: {}. Stopped so that no other data source is used by mistake",
        config.source.name
    )))
}

pub fn find_source(
    project: &openidea_plugin::Project,
    source_id: &str,
) -> Result<crate::config::sources::SourceChoice, Error> {
    crate::config::sources::data_source_choices(project)
        .into_iter()
        // 页面还拿着旧 id 时，数据源可能已经连上、换成了宿主的 id，按名称找。
        .find(|choice| {
            choice.source.source_id == source_id
                || source_id.strip_prefix(CONFIG_ID_PREFIX) == Some(&choice.source.name)
        })
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))
}

/// 没连接时，插件自己建的数据源直接连上；别的只能由用户连接。
pub fn ensure_connected(
    ctx: &Invocation,
    choice: &crate::config::sources::SourceChoice,
) -> Result<String, Error> {
    if choice.connected {
        Ok(choice.source.source_id.clone())
    } else if choice.source.name.starts_with(SOURCE_NAME_PREFIX) {
        connect_by_name(ctx, &choice.source.name)
    } else {
        Err(Error::Invalid(tr!(
            "数据源「{}」还没连接，请先在 Database 工具窗口连接",
            "The data source \"{}\" is not connected. Connect it in the Database tool window first",
            choice.source.name
        )))
    }
}

/// 配置文件里的数据源还没在宿主登记，没有连接 id，用名称代替。
pub const CONFIG_ID_PREFIX: &str = "config:";

/// 项目配置文件里的数据源（不含生产配置），dev 在前。
///
/// 一起给出连接目标的 id，用来认出连着的是不是配置里现在写的那个。
pub fn config_sources(project: &openidea_plugin::Project) -> Vec<(String, ConnectedDataSource)> {
    discover_configs(project)
        .unwrap_or_default()
        .into_iter()
        .map(|config| {
            let source = ConnectedDataSource {
                source_id: format!("{CONFIG_ID_PREFIX}{}", config.source.name),
                name: config.source.name,
                driver: config.source.driver,
                database: config.source.database,
            };
            (config.source.id, source)
        })
        .collect()
}

/// 连接插件自己建的数据源，返回宿主的连接 id。
///
/// 宿主只让插件连接它自己建的数据源；按名称找回对应的配置，和运行 SQL 用同一条路径（生产配置已排除）。
pub fn connect_by_name(ctx: &Invocation, name: &str) -> Result<String, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let configs = discover_configs(&project)?;
    let mut matches = configs.iter().filter(|c| c.source.name == name);
    match (matches.next(), matches.next()) {
        (Some(config), None) => connect_config(&project, config),
        _ => Err(Error::Invalid(tr!(
            "找不到数据源「{name}」对应的配置文件，请在 Database 工具窗口里连接它",
            "No configuration file was found for the data source \"{name}\". Connect it in the Database tool window"
        ))),
    }
}

/// 同步插件数据源；宿主数据源文件只由宿主维护，插件不直接改写。
pub fn upsert_config_source(
    project: &openidea_plugin::Project,
    config: &SqlConfig,
) -> Result<(), Error> {
    project.upsert_data_source(&config.source).map_err(|error| {
        if is_empty_sources_table_error(&error) {
            Error::Invalid(
                tr!("检测到 .openidea/data-sources.toml 中存在空的 data-source = []，宿主拒绝写入插件数据源。请在数据库工具窗口重建或修复项目数据源后重试；插件不会直接改写该文件。", ".openidea/data-sources.toml has an empty data-source = [], so the data source could not be added. Repair the project's data sources in the Database tool window and try again. The plugin never edits that file itself."),
            )
        } else {
            error
        }
    })
}

/// 判断错误是否为 OpenIDEA 拒绝 `data-source = []` 空数组格式的校验失败。
pub fn is_empty_sources_table_error(error: &Error) -> bool {
    error
        .to_string()
        .contains("plugin sources require [[data-source]] tables")
}

/// 只匹配本次连接新增且带插件前缀的数据源，避免误用用户已有的同名连接。
pub fn match_connected_source(
    before: &[ConnectedDataSource],
    after: &[ConnectedDataSource],
    config: &SqlConfig,
) -> Option<String> {
    if !config.source.name.starts_with(SOURCE_NAME_PREFIX) {
        return None;
    }
    let before_ids: BTreeSet<&str> = before
        .iter()
        .map(|source| source.source_id.as_str())
        .collect();
    let matches: Vec<_> = after
        .iter()
        .filter(|source| {
            !before_ids.contains(source.source_id.as_str())
                && source.name == config.source.name
                && source.driver.eq_ignore_ascii_case(&config.source.driver)
                && source.database == config.source.database
        })
        .collect();
    (matches.len() == 1).then(|| matches[0].source_id.clone())
}

#[cfg(test)]
#[path = "connect_tests.rs"]
mod tests;
