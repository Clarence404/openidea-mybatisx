//! Search Everywhere 的 MyBatis 分类：按 Mapper 方法名和 XML 语句检索。
use openidea_plugin::search::{SearchItem, SearchPage, SearchProvider, SearchTarget};
use openidea_plugin::{Error, Invocation, Location, Project, TextQuery};

use crate::syntax::java::parse_java;
use crate::syntax::text::Lines;
use crate::syntax::xml::parse_mapper;

#[derive(Default)]
pub struct MybatisSearch;

impl SearchProvider for MybatisSearch {
    fn search(
        &mut self,
        category: &str,
        query: &str,
        limit: u32,
        ctx: &Invocation,
    ) -> Result<SearchPage, Error> {
        if category != "mybatis" {
            return Ok(SearchPage::default());
        }
        let Some(project) = ctx.project() else {
            return Ok(SearchPage::default());
        };
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(SearchPage::default());
        }
        let limit = limit as usize;
        let matches = |name: &str| name.to_lowercase().contains(&needle);
        let mut items = Vec::new();
        // 只搜方法声明那样的行：常见的词（`select`）在一个文件里就能出现几百次，会占满上限。
        let name = regex_escape(&needle);
        let (paths, more_java) = files_with(&project, &format!(r"{name}\w*\s*\("), JAVA_FILES)?;
        for path in paths {
            if items.len() > limit {
                break;
            }
            let Ok(text) = project.read_file(&path) else {
                continue;
            };
            let Some(java) = parse_java(&text).filter(|java| java.is_mapper()) else {
                continue;
            };
            let lines = Lines::new(&text);
            for method in java.methods.iter().filter(|m| matches(&m.name)) {
                items.push(SearchItem {
                    id: format!("{}#{}", java.fqn, method.name),
                    title: method.name.clone(),
                    description: Some(format!("{} · {}", java.fqn, method.return_type)),
                    target: SearchTarget::Location(Location {
                        path: path.clone(),
                        range: lines.range(method.name_start, method.name_end),
                    }),
                });
            }
        }
        // Mapper XML 按内容认，不看文件名。
        let id = format!(r#"id\s*=\s*["'][^"']*{name}"#);
        let (paths, more_xml) = files_with(&project, &id, &["*.xml"])?;
        for path in paths {
            if items.len() > limit {
                break;
            }
            let Ok(text) = project.read_file(&path) else {
                continue;
            };
            let Some(xml) = parse_mapper(&text) else {
                continue;
            };
            let lines = Lines::new(&text);
            for stmt in &xml.statements {
                let Some(id) = stmt.attr_value("id").filter(|id| matches(id)) else {
                    continue;
                };
                items.push(SearchItem {
                    id: format!("{path}#{id}"),
                    title: id.to_owned(),
                    description: Some(format!("XML · {}", stmt.tag)),
                    target: SearchTarget::Location(Location {
                        path: path.clone(),
                        range: lines.range(stmt.start, stmt.start + 1),
                    }),
                });
            }
        }
        let has_more = more_java || more_xml || items.len() > limit;
        items.truncate(limit);
        Ok(SearchPage { items, has_more })
    }
}

/// Mapper 接口可能在的文件，与 `JavaType::is_mapper` 认的名字和包一致；
/// 不收窄的话，大型项目的普通 Java 文件会占满上限。
const JAVA_FILES: &[&str] = &[
    "**/*Mapper.java",
    "**/*Dao.java",
    "**/*DAO.java",
    "**/mapper/**/*.java",
    "**/mappers/**/*.java",
    "**/dao/**/*.java",
];

/// 含有 `pattern` 的文件，以及是否还有没列出来的。
fn files_with(
    project: &Project,
    pattern: &str,
    include: &[&str],
) -> Result<(Vec<String>, bool), Error> {
    let query = TextQuery {
        pattern: pattern.to_owned(),
        regex: true,
        case_sensitive: false,
        whole_word: false,
        include: include.iter().map(|&glob| glob.to_owned()).collect(),
        exclude: vec![],
    };
    let found = project.search_text(&query, 1_000)?;
    let mut paths: Vec<_> = found.matches.into_iter().map(|m| m.location.path).collect();
    paths.sort();
    paths.dedup();
    Ok((paths, found.limit_hit))
}

fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let special = !c.is_alphanumeric() && c != '_' && !c.is_whitespace();
            special.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::TextSearch;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn finds_mapper_method_after_unrelated_java_files() {
        let host = MockHost::install();
        // 宿主按 include 分别检索 Java 与 XML，这里模拟两次查询的命中。
        host.on_search(|query, _| {
            let path = if query.include.iter().any(|i| i.ends_with(".xml")) {
                "/project/mapper/AreaMapper.xml"
            } else {
                "/project/src/AreaMapper.java"
            };
            Ok(TextSearch {
                matches: vec![openidea_plugin::TextMatch {
                    location: Location {
                        path: path.into(),
                        range: Default::default(),
                    },
                    line: "selectProvince".into(),
                }],
                limit_hit: false,
            })
        });
        for index in 0..400 {
            host.add_file(&format!("src/A{index:03}.java"), "class Unrelated {}");
        }
        host.add_file(
            "src/AreaMapper.java",
            "package example; @Mapper interface AreaMapper { void selectProvince(); }",
        );
        let page = MybatisSearch
            .search("mybatis", "selectProvince", 20, &host.invocation())
            .unwrap();
        assert!(page.items.iter().any(|item| item.title == "selectProvince"));
    }
}
