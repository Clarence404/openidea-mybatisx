//! 左侧的面板，一个标签页一个文件；网页在 `web/`。
pub mod bridge;
pub mod codegen;
pub mod dynamic_sql;
pub mod mappers;
pub mod run_dialog;
pub mod sql_log;
pub mod wrappers;

#[cfg(test)]
mod tests;
