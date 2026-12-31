//! 数据库的一张表，和它在 Java 里的名字。
use crate::codegen::method_name::mapping::Column;
use crate::codegen::settings::GenSettings;
use crate::project::xml_files::cached_search;
use crate::syntax::dialect::Dialect;
use crate::syntax::java::Annotation;
use crate::syntax::text::snake_to_camel;
use openidea_plugin::{DatabaseColumn, Error, Project};
use std::collections::{BTreeMap, BTreeSet};

/// 要生成代码的表。
pub struct Table {
    pub name: String,
    /// 不在连接默认的 schema 里时才有，要写进 `@TableName`。
    pub schema: Option<String>,
    pub dialect: Dialect,
    pub comment: Option<String>,
    pub columns: Vec<DatabaseColumn>,
    pub key_type: KeyType,
}

/// `@TableId` 的 `type` 写什么。
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyType {
    /// 数据库和项目都没说，按列的类型猜。
    #[default]
    Guess,
    /// 不写，由 MyBatis-Plus 的全局配置决定。
    Global,
    /// `IdType` 里的一个名字。
    Named(String),
}

impl Table {
    pub fn read(
        project: &Project,
        source_id: &str,
        schema: &str,
        table: &str,
    ) -> Result<Self, Error> {
        let info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
            source_id: source_id.to_owned(),
            catalog: None,
            schema: schema.to_owned(),
            table: table.to_owned(),
        })?;
        let source = crate::config::sources::connected_data_sources(project)
            .into_iter()
            .find(|source| source.source_id == source_id)
            .unwrap_or_default();
        let dialect = Dialect::of(&source.driver);
        // MySQL 和 ClickHouse 的 schema 就是库；和连接的库相同时不写，换环境时库名常常不同。
        // Oracle 的 schema 是用户名，宿主没有告诉登录用户是谁，不写。
        let default = match dialect {
            Dialect::MySql | Dialect::ClickHouse => source.database.as_deref(),
            _ => dialect.default_schema(),
        };
        let other = default
            .filter(|default| !schema.is_empty() && !default.eq_ignore_ascii_case(schema))
            .map(|_| schema.to_owned());
        let mut table = Self {
            name: table.to_owned(),
            schema: other,
            dialect,
            comment: info.comment,
            columns: info.columns,
            key_type: KeyType::Guess,
        };
        table.key_type = table.find_key_type(project, source_id, schema);
        Ok(table)
    }

    /// 主键的值从哪来。数据库说了算，问不到时跟项目里的写法一致。
    fn find_key_type(&self, project: &Project, source_id: &str, schema: &str) -> KeyType {
        let Some(key) = self.key() else {
            return KeyType::Guess;
        };
        let java = self.dialect.java_type(&key.data_type);
        let generated = match java {
            _ if is_sequence(key) => Some(true),
            "java.lang.Long" | "java.lang.Integer" if key.default_value.is_none() => {
                is_generated(project, source_id, schema, self, key)
            }
            "java.lang.Long" | "java.lang.Integer" | "java.lang.String" => Some(false),
            _ => return KeyType::Guess,
        };
        let named = |name: &str| KeyType::Named(name.to_owned());
        if generated == Some(true) {
            return named("AUTO");
        }
        let global = global_id_type(project);
        let is_auto = |ty: &KeyType| match ty {
            KeyType::Named(name) => name == "AUTO",
            KeyType::Global => global.as_deref() == Some("AUTO"),
            KeyType::Guess => false,
        };
        let small = java == "java.lang.Integer";
        let configured = global.is_some().then_some(KeyType::Global);
        let usual = [usual_key_type(project), configured]
            .into_iter()
            .flatten()
            .find(|ty| match ty {
                KeyType::Named(name) if name.contains("UUID") => java == "java.lang.String",
                // 雪花 id 放不进 int。
                _ => !small || is_auto(ty),
            });
        if generated.is_none() {
            return usual.unwrap_or_default();
        }
        // 数据库不生成，写成自增就插不进去。
        match usual {
            Some(usual) if !is_auto(&usual) => usual,
            _ if small => named("INPUT"),
            _ if is_auto(&KeyType::Global) => named("ASSIGN_ID"),
            _ => KeyType::Global,
        }
    }

    /// 能作 `@TableId` 的主键。联合主键没有：MyBatis-Plus 只认一个，标在其中一列上，
    /// `deleteById` 就会删掉这一列相同的所有行。其中有自增列或 `id` 时它自己就是唯一的。
    pub fn key(&self) -> Option<&DatabaseColumn> {
        let keys: Vec<_> = self.columns.iter().filter(|c| c.primary_key).collect();
        match keys.as_slice() {
            [key] => Some(key),
            keys => keys
                .iter()
                .find(|c| is_sequence(c) || c.name.eq_ignore_ascii_case("id"))
                .copied(),
        }
    }

    pub fn sql_name(&self) -> String {
        self.dialect
            .quoted(&self.name)
            .unwrap_or_else(|| self.name.clone())
    }
}

/// 默认值取自序列，是 PostgreSQL 的自增列。
pub fn is_sequence(column: &DatabaseColumn) -> bool {
    column
        .default_value
        .as_deref()
        .is_some_and(|value| value.to_ascii_lowercase().contains("nextval("))
}

/// 数据库自己给这个主键赋值吗。宿主给的列信息里没有这一项，要另外查一次系统表；
/// 没有 `database.query` 权限、查询失败都返回 `None`。
pub fn is_generated(
    project: &Project,
    source_id: &str,
    schema: &str,
    table: &Table,
    key: &DatabaseColumn,
) -> Option<bool> {
    let flag = match table.dialect {
        Dialect::MySql => "CASE WHEN EXTRA LIKE '%auto_increment%' THEN 1 ELSE 0 END",
        Dialect::Postgres => "CASE WHEN IS_IDENTITY = 'YES' THEN 1 ELSE 0 END",
        Dialect::SqlServer => {
            "COLUMNPROPERTY(OBJECT_ID(QUOTENAME(TABLE_SCHEMA) + '.' + QUOTENAME(TABLE_NAME)), COLUMN_NAME, 'IsIdentity')"
        }
        Dialect::ClickHouse => return Some(false),
        _ => return None,
    };
    let text = |value: &str| {
        let value = value.replace('\'', "''");
        match table.dialect {
            Dialect::MySql => format!("'{}'", value.replace('\\', "\\\\")),
            _ => format!("'{value}'"),
        }
    };
    let sql = format!(
        "SELECT {flag} FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} AND COLUMN_NAME = {}",
        text(schema),
        text(&table.name),
        text(&key.name)
    );
    let found = project
        .database_execute_query(source_id, &sql, Some(1))
        .ok()?;
    match found.rows.first()?.first()?.as_deref()? {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// 项目里的实体给 `@TableId` 写的 `type`，超过一半的才算习惯。
pub fn usual_key_type(project: &Project) -> Option<KeyType> {
    let mut count = BTreeMap::<KeyType, usize>::new();
    for hit in cached_search(project, "@TableId", &["*.java"]).ok()? {
        let Some((_, rest)) = hit.line.split_once("@TableId") else {
            continue;
        };
        let args = match (rest.trim_start().strip_prefix('('), rest.split_once(')')) {
            (Some(args), Some(_)) => args.split(')').next().unwrap_or(""),
            // 分几行写的，看不出来。
            (Some(_), None) => continue,
            (None, _) => "",
        };
        let annotation = Annotation {
            args: args.to_owned(),
            ..Annotation::default()
        };
        let name = annotation
            .arg("type")
            .and_then(|ty| ty.rsplit('.').next())
            .filter(|name| *name != "NONE");
        let ty = name.map_or(KeyType::Global, |name| KeyType::Named(name.to_owned()));
        *count.entry(ty).or_default() += 1;
    }
    let total: usize = count.values().sum();
    count
        .into_iter()
        .find(|(_, n)| n * 2 > total)
        .map(|(ty, _)| ty)
}

/// 配置文件里的 `mybatis-plus.global-config.db-config.id-type`，转成大写。
pub fn global_id_type(project: &Project) -> Option<String> {
    const TYPES: &[&str] = &[
        "AUTO",
        "NONE",
        "INPUT",
        "ASSIGN_ID",
        "ASSIGN_UUID",
        "ID_WORKER",
        "ID_WORKER_STR",
        "UUID",
    ];
    ["id-type", "idType"].iter().find_map(|key| {
        let files = ["*.yml", "*.yaml", "*.properties"];
        let found = cached_search(project, key, &files).ok()?;
        found.iter().find_map(|hit| {
            let (before, rest) = hit.line.split_once(key)?;
            let value = rest.trim_start().strip_prefix([':', '='])?;
            let value = value
                .split('#')
                .next()?
                .trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
                .to_uppercase();
            (!before.contains('#') && TYPES.contains(&value.as_str())).then_some(value)
        })
    })
}

/// 主键是不是自增，只看列的类型：没有默认值的整数多半是。
pub fn is_auto_key(column: &DatabaseColumn, dialect: Dialect) -> bool {
    let integer = matches!(
        dialect.java_type(&column.data_type),
        "java.lang.Long" | "java.lang.Integer"
    );
    is_sequence(column)
        || (integer && column.default_value.is_none() && dialect != Dialect::ClickHouse)
}

pub fn entity_class_name(table: &str, settings: &GenSettings) -> String {
    let name = strip_prefix(table, &settings.table_prefix);
    let mut class_name = snake_to_camel(&identifier(name), true);
    if !class_name.starts_with(|c: char| c.is_alphabetic()) {
        class_name.insert(0, 'T');
    }
    class_name.push_str(&settings.entity_suffix);
    class_name
}

/// 标识符里不能有的字符当作分隔。
pub fn identifier(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '$' {
                c
            } else {
                '_'
            }
        })
        .collect();
    name.trim_matches('_').to_owned()
}

/// 列对应的属性名：小写开头，避开关键字，不能以数字开头。
pub fn property_name(column: &str) -> String {
    let mut name = snake_to_camel(&identifier(column), false);
    // `UserName`、`IDCard` 这样的列名，开头的一串大写都要变成小写。
    let upper = name.chars().take_while(|c| c.is_uppercase()).count();
    let lower = match name.chars().nth(upper) {
        Some(next) if upper > 1 && next.is_lowercase() => upper - 1,
        _ => upper,
    };
    name = name
        .chars()
        .enumerate()
        .map(|(i, c)| if i < lower { c.to_ascii_lowercase() } else { c })
        .collect();
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '$') {
        name.insert(0, '_');
    }
    if name == "_" || KEYWORDS.contains(&name.as_str()) {
        name.push_str(if name == "_" { "column" } else { "_" });
    }
    name
}

pub const KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
];

/// `name` 已经用过时加上序号，如 `userName2`。
pub fn unused(name: String, used: &mut BTreeSet<String>) -> String {
    let mut out = name.clone();
    let mut n = 2;
    while !used.insert(out.clone()) {
        out = format!("{name}{n}");
        n += 1;
    }
    out
}

/// 前缀不分大小写：Oracle 的表名是大写，设置里常写 `t_`。
pub fn strip_prefix<'a>(name: &'a str, prefixes: &str) -> &'a str {
    for prefix in prefixes.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if name
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && name.len() > prefix.len()
        {
            return &name[prefix.len()..];
        }
    }
    name
}

/// 表的各列和推出来的属性名。
pub fn table_columns(table: &Table) -> Vec<Column> {
    let mut used = BTreeSet::new();
    table
        .columns
        .iter()
        .map(|c| Column {
            property: unused(property_name(&c.name), &mut used),
            column: c.name.clone(),
            ..Column::default()
        })
        .collect()
}
