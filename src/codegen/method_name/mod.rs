//! 从方法名生成 SQL（原版叫 SmartJPA）。
pub mod grammar;
pub mod insert;
pub mod mapping;
pub mod sql;

#[cfg(test)]
mod tests;
