//! 项目里写的数据源：读配置文件，跳过生产环境，连上。
pub mod connect;
pub mod discover;
pub mod entries;
pub mod formats;
pub mod jdbc;
pub mod profile;
pub mod sources;
#[cfg(test)]
pub mod test_support;
