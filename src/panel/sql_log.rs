//! 「SQL 日志」页。
use crate::panel::bridge::show;
use crate::sql::log as sql_log;
use openidea_plugin::{Error, host};
use serde_json::{Value, json};

/// 剪贴板里的日志放到面板里还原，没还原成的和原因也在那里。
pub fn show_clipboard_log() -> Result<(), Error> {
    let raw = clipboard_text()?;
    // 一条也认不出来时直接说原因，不打开面板。
    sql_log::parse_entries_detailed(&raw)?;
    show(json!({"tab": "sqllog", "raw": raw}))
}

pub fn clipboard_text() -> Result<String, Error> {
    host::read_clipboard()?
        .text
        .ok_or_else(|| Error::Invalid(tr!("剪贴板没有文本", "The clipboard has no text")))
}

pub fn convert_log(log: &str, ignored_raw: &str) -> Result<Value, Error> {
    if log.trim().is_empty() {
        return Err(Error::Invalid(tr!(
            "请粘贴 MyBatis SQL 日志",
            "Paste a MyBatis SQL log"
        )));
    }
    let ignored: Vec<String> = ignored_raw
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    let outcome = sql_log::parse_entries_detailed(log)?;
    let format = outcome
        .entries
        .first()
        .map(|entry| entry.format)
        .unwrap_or("");
    let entries: Vec<_> = outcome
        .entries
        .into_iter()
        .filter(|entry| !sql_log::references_ignored_table(&entry.executable_sql, &ignored))
        .collect();
    let summary = json!({
        "total": entries.len(),
        "selectCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "select").count(),
        "insertCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "insert").count(),
        "updateCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "update").count(),
        "deleteCount": entries.iter().filter(|entry| sql_kind(&entry.executable_sql) == "delete").count(),
    });
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                "preparing": entry.preparing,
                "rawParameters": entry.parameters,
                "executableSql": entry.executable_sql,
                "kind": sql_kind(&entry.executable_sql),
                "format": entry.format,
            })
        })
        .collect();
    Ok(json!({
        "entries": entries,
        "summary": summary,
        "errors": outcome.errors,
        "format": format,
    }))
}

pub fn sql_kind(sql: &str) -> &'static str {
    match sql
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "select" => "select",
        "insert" => "insert",
        "update" => "update",
        "delete" => "delete",
        _ => "other",
    }
}
