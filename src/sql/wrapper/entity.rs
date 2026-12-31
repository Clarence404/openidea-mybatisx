//! 实体对应的表、列和逻辑删除字段。
use crate::syntax::java::JavaType;

/// 由项目实体解析出的表名与字段列映射。
#[derive(Clone, Debug, Default)]
pub struct EntityInfo {
    pub table: String,
    pub columns: Vec<(String, String)>,
    pub logic_delete: Option<LogicDelete>,
    /// 还没读到的父类：它的字段可能有自定义列名或逻辑删除。
    pub unread_parent: Option<String>,
}

/// `@TableLogic` 字段；值是可以直接写进 SQL 的字面量。
#[derive(Clone, Debug)]
pub struct LogicDelete {
    pub column: String,
    pub normal: String,
    pub deleted: String,
    /// 注解没写全，用的是 MyBatis-Plus 的默认值。
    pub defaults: bool,
}

impl EntityInfo {
    /// 实体属性名映射到数据库列名；未知属性按 MyBatis-Plus 的规则推断。
    pub fn column(&self, property: &str) -> String {
        self.columns
            .iter()
            // MyBatis-Plus 查列名时不分大小写：`getURL` 和字段 `url` 对得上。
            .find(|(field, _)| field.eq_ignore_ascii_case(property))
            .map(|(_, column)| column.clone())
            .unwrap_or_else(|| camel_to_underline(property))
    }

    /// 加上一个类自己声明的字段；子类的字段先加，同名时以子类为准。
    pub fn add_fields(&mut self, ty: &JavaType) {
        // `Model` 是 MyBatis-Plus 自己的基类，没有列。
        self.unread_parent = ty
            .superclass
            .clone()
            .filter(|name| !matches!(name.rsplit('.').next(), Some("Model" | "Object")));
        for field in &ty.fields {
            let settings = field.annotation("TableField");
            if settings.and_then(|a| a.arg("exist")) == Some("false")
                || self.columns.iter().any(|(name, _)| *name == field.name)
            {
                continue;
            }
            let column = ["TableId", "TableField"]
                .iter()
                .find_map(|name| {
                    let annotation = field.annotation(name)?;
                    let column = annotation.arg("value")?;
                    // 写成常量的列名看不到内容。
                    annotation
                        .args
                        .contains(&format!("\"{column}\""))
                        .then_some(column)
                })
                .filter(|column| !column.is_empty())
                .map_or_else(|| camel_to_underline(&field.name), str::to_owned);
            if let Some(logic) = field.annotation("TableLogic")
                && self.logic_delete.is_none()
            {
                let given = |key| logic.arg(key).filter(|value| !value.is_empty());
                let literal = |value: &str| {
                    if value.eq_ignore_ascii_case("null") {
                        "NULL".to_owned()
                    } else if field.ty == "String" {
                        format!("'{value}'")
                    } else {
                        value.to_owned()
                    }
                };
                let (normal, deleted) = (given("value"), given("delval"));
                self.logic_delete = Some(LogicDelete {
                    column: column.clone(),
                    normal: literal(normal.unwrap_or("0")),
                    deleted: literal(deleted.unwrap_or("1")),
                    defaults: normal.is_none() || deleted.is_none(),
                });
            }
            self.columns.push((field.name.clone(), column));
        }
    }
}

/// MyBatis-Plus 的命名规则：每个大写字母前都加下划线，`userID` 是 `user_i_d`。
pub fn camel_to_underline(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if index > 0 && ch.is_uppercase() {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// 收集实体的表名与字段列映射，供列名解析使用。
pub fn entity_info(ty: &JavaType) -> EntityInfo {
    let name = ty.annotations.iter().find(|a| a.name == "TableName");
    let table = ty
        .table_name()
        .unwrap_or_else(|| camel_to_underline(&ty.name));
    let schema = name.and_then(|a| a.arg("schema")).filter(|s| !s.is_empty());
    let mut info = EntityInfo {
        table: match schema {
            Some(schema) => format!("{schema}.{table}"),
            None => table,
        },
        ..EntityInfo::default()
    };
    info.add_fields(ty);
    info
}
