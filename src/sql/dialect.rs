//! 各种数据库怎么写一个值。
use openidea_plugin::Error;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlDialect {
    Standard,
    MySql,
    Postgres,
    SqlServer,
    Oracle,
    ClickHouse,
    Sqlite,
}

impl SqlDialect {
    pub fn from_driver(driver: &str) -> Self {
        match driver.to_ascii_lowercase().as_str() {
            "mysql" | "mariadb" => Self::MySql,
            "postgres" | "postgresql" => Self::Postgres,
            "sqlserver" | "mssql" => Self::SqlServer,
            "oracle" => Self::Oracle,
            "clickhouse" => Self::ClickHouse,
            "sqlite" | "sqlite3" => Self::Sqlite,
            _ => Self::Standard,
        }
    }
}

pub fn literal_for_dialect(value: &Value, dialect: SqlDialect) -> Result<String, Error> {
    match value {
        Value::Null => Ok("NULL".into()),
        Value::Bool(value) => {
            // SQL Server 与旧版 Oracle 没有布尔字面量，用 1/0 保持可执行。
            let literal = match dialect {
                SqlDialect::SqlServer | SqlDialect::Oracle => {
                    if *value {
                        "1"
                    } else {
                        "0"
                    }
                }
                _ => {
                    if *value {
                        "TRUE"
                    } else {
                        "FALSE"
                    }
                }
            };
            Ok(literal.into())
        }
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => {
            if value.contains('\0') {
                return Err(Error::Invalid(tr!(
                    "参数值不能包含 NUL 字符",
                    "A parameter value cannot contain NUL"
                )));
            }
            Ok(quote_string(value, dialect))
        }
        _ => Err(Error::Invalid(tr!(
            "参数仅支持标量值",
            "A parameter must be a single value"
        ))),
    }
}

pub fn quote_string(value: &str, dialect: SqlDialect) -> String {
    match dialect {
        // MySQL/MariaDB 默认把反斜杠当转义符；同时转义反斜杠和单引号，
        // 使 NO_BACKSLASH_ESCAPES 模式下也不会改变引号边界。
        SqlDialect::MySql | SqlDialect::ClickHouse => {
            let escaped = value.replace('\\', "\\\\").replace('\'', "''");
            format!("'{escaped}'")
        }
        // E'' 显式启用反斜杠转义，不受 standard_conforming_strings 设置影响；
        // 没有反斜杠时两种写法等价，用普通引号更好读。
        SqlDialect::Postgres if value.contains('\\') => {
            let escaped = value.replace('\\', "\\\\").replace('\'', "''");
            format!("E'{escaped}'")
        }
        // N'' 保留 SQL Server 的 Unicode 字符。
        SqlDialect::SqlServer => format!("N'{}'", value.replace('\'', "''")),
        SqlDialect::Postgres | SqlDialect::Oracle | SqlDialect::Sqlite | SqlDialect::Standard => {
            format!("'{}'", value.replace('\'', "''"))
        }
    }
}

pub fn raw_value(value: &Value) -> Result<String, Error> {
    match value {
        // MyBatis 的 `${}` 遇到 null 什么都不写。
        Value::Null => Ok(String::new()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Number(value) => Ok(value.to_string()),
        Value::String(value) => Ok(value.clone()),
        _ => Err(Error::Invalid(tr!(
            "${{}} 仅支持标量值",
            "${{}} must be a single value"
        ))),
    }
}

#[cfg(test)]
#[path = "dialect_tests.rs"]
mod tests;
