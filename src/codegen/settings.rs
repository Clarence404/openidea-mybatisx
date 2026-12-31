//! 代码生成的设置。
use openidea_plugin::host;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct GenSettings {
    /// 生成到哪个模块，相对项目根目录；空为项目根。
    pub module_dir: String,
    pub mapper_dir: String,
    pub base_package: String,
    /// 新实体所在的子包，常见 `entity`、`domain`、`model`。
    pub entity_package: String,
    /// Mapper 接口所在的子包，常见 `mapper` 或 `dao`。
    pub mapper_package: String,
    pub author: String,
    pub lombok: bool,
    pub comments: bool,
    pub entity_suffix: String,
    pub table_prefix: String,
    pub logic_delete: String,
}

impl GenSettings {
    pub fn load() -> Self {
        let mapper_dir = host::setting_string("mapperXmlDir").unwrap_or_default();
        let base_package = host::setting_string("basePackage")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "com.example".into());
        Self {
            module_dir: host::setting_string("moduleDir").unwrap_or_default(),
            mapper_dir: if mapper_dir.trim().is_empty() {
                "src/main/resources/mapper".into()
            } else {
                mapper_dir
            },
            base_package,
            entity_package: "entity".into(),
            mapper_package: "mapper".into(),
            author: host::setting_string("author").unwrap_or_default(),
            lombok: host::setting_bool("useLombok").unwrap_or(true),
            comments: host::setting_bool("generateComments").unwrap_or(true),
            entity_suffix: host::setting_string("entitySuffix").unwrap_or_default(),
            table_prefix: host::setting_string("tablePrefix").unwrap_or_default(),
            logic_delete: host::setting_string("logicDeleteColumn").unwrap_or_default(),
        }
    }

    /// 面板里的临时设置覆盖 IDE 设置；不写回设置，避免页面操作意外改动全局配置。
    pub fn from_json(value: &Value) -> Self {
        let mut settings = Self::load();
        if let Some(text) = value.get("moduleDir").and_then(Value::as_str) {
            settings.module_dir = text.trim().to_owned();
        }
        if let Some(text) = value.get("mapperDir").and_then(Value::as_str) {
            settings.mapper_dir = if text.trim().is_empty() {
                "src/main/resources/mapper".into()
            } else {
                text.trim().to_owned()
            };
        }
        if let Some(text) = value.get("basePackage").and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            settings.base_package = text.trim().to_owned();
        }
        for (key, package) in [
            ("entityPackage", &mut settings.entity_package),
            ("mapperPackage", &mut settings.mapper_package),
        ] {
            let text = value.get(key).and_then(Value::as_str).unwrap_or("");
            let text = text.trim().trim_matches('.');
            if !text.is_empty() {
                *package = text.to_owned();
            }
        }
        if let Some(text) = value.get("author").and_then(Value::as_str) {
            settings.author = text.trim().to_owned();
        }
        if let Some(value) = value.get("useLombok").and_then(Value::as_bool) {
            settings.lombok = value;
        }
        if let Some(value) = value.get("generateComments").and_then(Value::as_bool) {
            settings.comments = value;
        }
        if let Some(text) = value.get("entitySuffix").and_then(Value::as_str) {
            settings.entity_suffix = text.trim().to_owned();
        }
        if let Some(text) = value.get("tablePrefix").and_then(Value::as_str) {
            settings.table_prefix = text.trim().to_owned();
        }
        if let Some(text) = value.get("logicDeleteColumn").and_then(Value::as_str) {
            settings.logic_delete = text.trim().to_owned();
        }
        settings
    }

    /// 模块目录，以 `/` 结尾；根目录是空的。
    pub fn module(&self) -> String {
        let module = self.module_dir.replace('\\', "/");
        match module.trim_matches('/') {
            "" => String::new(),
            dir => format!("{dir}/"),
        }
    }

    pub fn sources(&self) -> String {
        format!("{}src/main/java/", self.module())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "moduleDir": self.module_dir,
            "mapperDir": self.mapper_dir,
            "basePackage": self.base_package,
            "entityPackage": self.entity_package,
            "mapperPackage": self.mapper_package,
            "author": self.author,
            "useLombok": self.lombok,
            "generateComments": self.comments,
            "entitySuffix": self.entity_suffix,
            "tablePrefix": self.table_prefix,
            "logicDeleteColumn": self.logic_delete,
        })
    }
}
