//! 几个文件的测试共用的东西。
use crate::config::connect::SourceHost;
use crate::config::discover::SOURCE_NAME_PREFIX;
use crate::config::discover::parse_config;
use crate::config::discover::{SqlConfig, discover_configs};
use openidea_plugin::mock::MockHost;
use openidea_plugin::{ConnectedDataSource, Error, PluginDataSource};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// 和 OpenIDEA 一样按数据源 id 保存密码：更新数据源会断开连接，但保留密码；删除时一起清掉。
#[derive(Default)]
pub struct FakeHost {
    pub sources: RefCell<BTreeMap<String, PluginDataSource>>,
    pub passwords: RefCell<BTreeMap<String, String>>,
    /// 插件存过的密码；`passwords` 里的可能已经被用户改掉。
    given: RefCell<BTreeMap<String, String>>,
    connected: RefCell<BTreeSet<String>>,
    /// 每次连接时发给数据库的：主机和密码。
    pub logins: RefCell<Vec<(String, Option<String>)>>,
}

impl SourceHost for FakeHost {
    fn owned_sources(&self) -> Result<Vec<String>, Error> {
        Ok(self.sources.borrow().keys().cloned().collect())
    }
    fn upsert(&self, config: &SqlConfig) -> Result<(), Error> {
        let source = config.source.clone();
        self.connected.borrow_mut().remove(&source.id);
        self.sources.borrow_mut().insert(source.id.clone(), source);
        Ok(())
    }
    fn remove(&self, id: &str) -> Result<(), Error> {
        self.connected.borrow_mut().remove(id);
        self.passwords.borrow_mut().remove(id);
        self.sources
            .borrow_mut()
            .remove(id)
            .map(|_| ())
            .ok_or_else(|| Error::NotFound(id.to_owned()))
    }
    fn set_credential(&self, id: &str, password: &str) -> Result<(), Error> {
        for saved in [&self.passwords, &self.given] {
            saved
                .borrow_mut()
                .insert(id.to_owned(), password.to_owned());
        }
        Ok(())
    }
    fn gave_credential(&self, id: &str, password: &str) -> bool {
        self.given
            .borrow()
            .get(id)
            .is_some_and(|given| given == password)
    }
    fn live(&self, source: &PluginDataSource) -> Result<Option<String>, Error> {
        let live = self.connected.borrow().contains(&source.id);
        Ok(live.then(|| format!("plugin-{}", source.id)))
    }
    fn connect(&self, id: &str) -> Result<(), Error> {
        let host = self.sources.borrow()[id].host.clone().unwrap_or_default();
        let password = self.passwords.borrow().get(id).cloned();
        self.logins.borrow_mut().push((host, password));
        self.connected.borrow_mut().insert(id.to_owned());
        Ok(())
    }
    fn connected(&self) -> Result<Vec<ConnectedDataSource>, Error> {
        let sources = self.sources.borrow();
        Ok(self
            .connected
            .borrow()
            .iter()
            .map(|id| ConnectedDataSource {
                source_id: format!("plugin-{id}"),
                name: sources[id].name.clone(),
                driver: sources[id].driver.clone(),
                database: sources[id].database.clone(),
            })
            .collect())
    }
}

pub const DEV_YML: &str = "src/main/resources/application-dev.yml";

pub fn postgres(host: &str, extra: &str) -> SqlConfig {
    let text = format!(
        "spring:\n  datasource:\n    url: jdbc:postgresql://{host}:5432/app\n    username: dev\n{extra}"
    );
    parse_config(DEV_YML, &text).unwrap()
}

pub const RESOURCES: &str = "src/main/resources";

pub const SOME_SOURCE: &str = "spring:\n  datasource:\n    url: jdbc:mysql://some-db:3306/app\n";

pub fn found(root: &str, files: &[(&str, &str)]) -> Vec<SqlConfig> {
    let mock = MockHost::install();
    mock.set_project_root(Some(root));
    for (path, text) in files {
        mock.add_file(&format!("{root}/{path}"), text);
    }
    discover_configs(&mock.invocation().project().unwrap()).unwrap_or_default()
}

/// 从这个文件里能连到哪些主机。
pub fn hosts(file: &str, text: &str) -> Vec<String> {
    found("/project", &[(&format!("{RESOURCES}/{file}"), text)])
        .into_iter()
        .filter_map(|config| config.source.host)
        .collect()
}

/// 每个数据源的名称和主机。
pub fn sources(file: &str, text: &str) -> Vec<(String, String)> {
    found("/project", &[(&format!("{RESOURCES}/{file}"), text)])
        .into_iter()
        .map(|config| {
            let name = config.source.name.replace(SOURCE_NAME_PREFIX, "");
            (name, config.source.host.unwrap_or_default())
        })
        .collect()
}

pub const DYNAMIC: &str = "spring:
  datasource:
    username: shared
    password: shared-secret
    dynamic:
      primary: master
      datasource:
        archive:
          url: jdbc:mysql://archive-db:3306/app
        master:
          url: jdbc:mysql://master-db:3306/app
        online:
          url: jdbc:mysql://online-db:3306/app
        slave:
          url: jdbc:mysql://slave-db:3306/app
          username: reader
          password: slave-secret
";

/// 每个数据源的名称、主机、用户名和密码。
pub fn logins(files: &[(&str, &str)]) -> Vec<[String; 4]> {
    let files: Vec<_> = files
        .iter()
        .map(|(file, text)| (format!("{RESOURCES}/{file}"), *text))
        .collect();
    let files: Vec<_> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    found("/project", &files)
        .into_iter()
        .map(|config| {
            [
                config.source.name.replace(SOURCE_NAME_PREFIX, ""),
                config.source.host.unwrap_or_default(),
                config.source.user.unwrap_or_default(),
                config.password.unwrap_or_default(),
            ]
        })
        .collect()
}
