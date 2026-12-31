//! 写代码：从方法名生成 SQL，从表生成整套文件。
pub mod bundle;
pub mod entity;
pub mod method_name;
pub mod settings;
pub mod statement;
pub mod statement_names;
pub mod table;
pub mod templates;

#[cfg(test)]
mod tests;
