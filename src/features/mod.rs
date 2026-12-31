//! 编辑器里的功能：跳转、补全、检查、改名、图标。
pub mod actions;
pub mod completion;
pub mod diagnostics;
pub mod file_icons;
pub mod index;
pub mod inspections;
pub mod language;
pub mod navigation;
pub mod provider;
pub mod rename;
pub mod search;
pub mod symbols;

#[cfg(test)]
mod tests;
