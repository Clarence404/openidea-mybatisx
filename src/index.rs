//! 后台文档索引：把 Mapper 方法、XML 语句和 `#{}` 参数连成项目级关联。
use openidea_plugin::indexing::{Anchor, Document, DocumentIndexer, Edges};

use crate::java::parse_java;
use crate::xml::{param_refs, parse_mapper};

#[derive(Default)]
pub struct MybatisIndexer;

impl DocumentIndexer for MybatisIndexer {
    fn index(&mut self, doc: &Document) -> Edges {
        if doc.path.ends_with(".java") {
            java_edges(doc)
        } else if doc.path.ends_with(".xml") {
            xml_edges(doc)
        } else {
            Edges::default()
        }
    }
}

fn java_edges(doc: &Document) -> Edges {
    let Some(java) = parse_java(&doc.text) else {
        return Edges::default();
    };
    if !java.is_mapper() {
        return injected_mappers(doc, &java);
    }
    let mut edges = Edges::default();
    // 接口名 ↔ `<mapper>` 标签；注入字段也跳到这里。
    let name = crate::text::range(&doc.text, java.name_start, java.name_end);
    edges.definitions.push(Anchor {
        key: type_key("mb-java", &java.fqn),
        range: name,
    });
    edges.markers.push(Anchor {
        key: type_key("mb-xml", &java.fqn),
        range: name,
    });
    // default 方法有自己的实现，没有对应的 XML 语句。
    for method in java.methods.iter().filter(|m| m.is_abstract()) {
        // 宿主优先使用索引跳转：Java 定义与 XML 语句使用不同的键，避免跳回自身。
        let key = method_key(&java.fqn, &method.name);
        edges.definitions.push(Anchor {
            key,
            range: crate::text::range(&doc.text, method.name_start, method.name_end),
        });
        edges.definitions.push(Anchor {
            key: marker_key("mb-java", &java.fqn, &method.name),
            range: crate::text::range(&doc.text, method.name_start, method.name_end),
        });
        edges.references.push(Anchor {
            key: statement_key(&java.fqn, &method.name),
            range: crate::text::range(&doc.text, method.name_start, method.name_end),
        });
        edges.markers.push(Anchor {
            key: marker_key("mb-xml", &java.fqn, &method.name),
            range: crate::text::range(&doc.text, method.name_start, method.name_end),
        });
    }
    edges.aliases.push(openidea_plugin::indexing::Alias {
        prefix: format!("{}#", java.name),
        target: format!("{}#", java.fqn),
    });
    edges
}

fn xml_edges(doc: &Document) -> Edges {
    let xml = parse_mapper(&doc.text);
    let namespace = xml.as_ref().and_then(|x| x.namespace.as_deref());
    crate::file_icons::xml_seen(&doc.path, namespace.is_some());
    let (Some(xml), Some(ns)) = (&xml, namespace) else {
        return Edges::default();
    };
    let mut edges = Edges::default();
    edges.definitions.push(Anchor {
        key: type_key("mb-xml", ns),
        range: crate::text::range(&doc.text, xml.namespace_start, xml.namespace_end),
    });
    if let Some(tag) = doc.text[..xml.namespace_start].rfind("<mapper") {
        edges.markers.push(Anchor {
            key: type_key("mb-java", ns),
            range: crate::text::range(&doc.text, tag, tag + "<mapper".len()),
        });
    }
    for stmt in &xml.statements {
        let Some(id) = stmt.attr("id") else { continue };
        let key = statement_key(ns, &id.value);
        edges.definitions.push(Anchor {
            key,
            range: crate::text::range(&doc.text, id.value_start, id.value_end),
        });
        edges.definitions.push(Anchor {
            key: marker_key("mb-xml", ns, &id.value),
            range: crate::text::range(&doc.text, id.value_start, id.value_end),
        });
        edges.references.push(Anchor {
            key: method_key(ns, &id.value),
            range: crate::text::range(&doc.text, id.value_start, id.value_end),
        });
        edges.markers.push(Anchor {
            key: marker_key("mb-java", ns, &id.value),
            // 图标放在标签那一行：id 可能写在下一行。
            range: crate::text::range(&doc.text, stmt.start, stmt.start + 1),
        });
        let body = &doc.text[stmt.start..stmt.end];
        for r in param_refs(body) {
            let head = r.expr.split('.').next().unwrap_or("");
            if head.is_empty() {
                continue;
            }
            edges.references.push(Anchor {
                key: format!("{ns}#param:{head}"),
                range: crate::text::range(
                    &doc.text,
                    stmt.start + r.expr_start,
                    stmt.start + r.expr_end,
                ),
            });
        }
    }
    edges
}

/// 普通类里注入的 Mapper 字段（`@Autowired`、`@Resource` 或构造器注入）：标到 Mapper 接口。
/// 目标不存在的键宿主不会画图标，所以这里只按类型名初筛。
fn injected_mappers(doc: &Document, java: &crate::java::JavaType) -> Edges {
    let mut edges = Edges::default();
    if java.kind != "class" {
        return edges;
    }
    let masked = crate::text::mask_java(&doc.text);
    for field in &java.fields {
        if !["Mapper", "Dao", "DAO"]
            .iter()
            .any(|s| field.ty.ends_with(s))
        {
            continue;
        }
        let candidates = if field.ty.contains('.') {
            vec![field.ty.clone()]
        } else {
            let suffix = format!(".{}", field.ty);
            let imports = || {
                masked
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("import ")?.strip_suffix(';'))
                    .map(str::trim)
            };
            match imports().find(|i| i.ends_with(&suffix)) {
                Some(import) => vec![import.to_owned()],
                // 同包，或来自 `import a.dao.*`：逐个给出，不存在的宿主会忽略。
                None => std::iter::once(java.package.as_str())
                    .chain(imports().filter_map(|i| i.strip_suffix(".*")))
                    .map(|package| format!("{package}{suffix}"))
                    .collect(),
            }
        };
        for fqn in candidates {
            edges.markers.push(Anchor {
                key: type_key("mb-java", &fqn),
                range: crate::text::range(&doc.text, field.name_start, field.name_end),
            });
        }
    }
    edges
}

fn type_key(direction: &str, fqn: &str) -> String {
    format!("{direction}#{fqn}")
}

/// Java 与 XML 分别占用独立的定义键，使双方的引用只指向对端。
fn method_key(namespace: &str, name: &str) -> String {
    format!("{namespace}#method:{name}")
}

fn statement_key(namespace: &str, name: &str) -> String {
    format!("{namespace}#stmt:{name}")
}

fn marker_key(direction: &str, namespace: &str, name: &str) -> String {
    format!("{direction}#{namespace}:{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_method_references_xml_statement_definition() {
        let java = "@Mapper interface AreaMapper { void selectProvince(); }";
        let doc = Document {
            path: "/project/AreaMapper.java".into(),
            text: java.into(),
            symbols: vec![],
        };
        let edges = MybatisIndexer.index(&doc);
        let key = statement_key("AreaMapper", "selectProvince");
        assert_eq!(edges.references.len(), 1);
        assert_eq!(edges.references[0].key, key);
        assert_eq!(edges.markers[0].key, type_key("mb-xml", "AreaMapper"));
        assert_eq!(
            edges.markers[1].key,
            marker_key("mb-xml", "AreaMapper", "selectProvince")
        );
        // 同一键若在 Java 侧也有定义，宿主导航会优先返回 Java 自身而非 XML。
        assert!(edges.definitions.iter().all(|a| a.key != key));
    }

    #[test]
    fn xml_statement_references_java_method_definition() {
        let _host = openidea_plugin::mock::MockHost::install();
        let xml = r#"<mapper namespace="AreaMapper"><select id="selectProvince">SELECT 1</select></mapper>"#;
        let doc = Document {
            path: "/project/AreaMapper.xml".into(),
            text: xml.into(),
            symbols: vec![],
        };
        let edges = MybatisIndexer.index(&doc);
        let key = statement_key("AreaMapper", "selectProvince");
        assert_eq!(edges.definitions[0].key, type_key("mb-xml", "AreaMapper"));
        assert_eq!(edges.definitions[1].key, key);
        assert_eq!(edges.markers[0].key, type_key("mb-java", "AreaMapper"));
        assert_eq!(
            edges.references[0].key,
            method_key("AreaMapper", "selectProvince")
        );
        assert_eq!(
            edges.markers[1].key,
            marker_key("mb-java", "AreaMapper", "selectProvince")
        );
        assert!(edges.references[0].key != edges.definitions[1].key);
    }

    fn keys(path: &str, text: &str) -> Vec<(String, u32)> {
        let doc = Document {
            path: path.into(),
            text: text.into(),
            symbols: vec![],
        };
        let markers = MybatisIndexer.index(&doc).markers;
        markers
            .into_iter()
            .map(|m| (m.key, m.range.start.line))
            .collect()
    }

    #[test]
    fn injected_mapper_fields_lead_to_the_interface() {
        let java = "package a.service;\nimport a.mapper.UserMapper;\nclass S {\n@Autowired\nprivate UserMapper userMapper;\nprivate final LocalMapper local;\nprivate String name;\n}";
        assert_eq!(
            keys("/p/S.java", java),
            [
                ("mb-java#a.mapper.UserMapper".to_owned(), 4),
                ("mb-java#a.service.LocalMapper".to_owned(), 5),
            ]
        );
    }

    #[test]
    fn a_wildcard_import_is_a_candidate() {
        let java = "package a;\nimport b.dao.*;\nclass S { @Autowired UserMapper m; }";
        assert_eq!(
            keys("/p/S.java", java),
            [
                ("mb-java#a.UserMapper".to_owned(), 2),
                ("mb-java#b.dao.UserMapper".to_owned(), 2),
            ]
        );
    }

    #[test]
    fn unmarked_mappers_count_and_default_methods_do_not() {
        let java = "package a.mapper;\npublic interface UserMapper {\nint a();\ndefault int b() { return 1; }\n}";
        assert_eq!(
            keys("/p/UserMapper.java", java),
            [
                ("mb-xml#a.mapper.UserMapper".to_owned(), 1),
                ("mb-xml#a.mapper.UserMapper:a".to_owned(), 2),
            ]
        );
    }

    /// 用真实项目检查不会崩溃、图标都有目标：`MYBATIS_PROJECT=目录 cargo test real_project -- --ignored --nocapture`。
    #[test]
    #[ignore = "needs MYBATIS_PROJECT"]
    fn real_project_markers_have_targets() {
        let _host = openidea_plugin::mock::MockHost::install();
        let root = std::env::var("MYBATIS_PROJECT").unwrap();
        let (mut dirs, mut files) = (vec![std::path::PathBuf::from(root)], 0);
        let (mut definitions, mut markers) = (std::collections::BTreeSet::new(), Vec::new());
        let mut slowest = (std::time::Duration::ZERO, String::new());
        let mut crashed = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if !name.starts_with('.') && name != "target" && name != "node_modules" {
                        dirs.push(path);
                    }
                    continue;
                }
                if !(name.ends_with(".java") || name.ends_with(".xml")) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let doc = Document {
                    path: path.to_string_lossy().replace('\\', "/"),
                    text,
                    symbols: vec![],
                };
                files += 1;
                let started = std::time::Instant::now();
                let Ok(edges) = std::panic::catch_unwind(|| MybatisIndexer.index(&doc)) else {
                    crashed.push(name);
                    continue;
                };
                slowest = slowest.max((started.elapsed(), name.clone()));
                definitions.extend(edges.definitions.into_iter().map(|a| a.key));
                markers.extend(edges.markers.into_iter().map(|a| (a.key, name.clone())));
            }
        }
        if let Ok(path) = std::env::var("MYBATIS_KEYS") {
            let keys: Vec<_> = markers.iter().map(|(k, _)| k.as_str()).collect();
            std::fs::write(path, keys.join("\n")).unwrap();
        }
        let missing: Vec<_> = markers
            .iter()
            .filter(|(key, _)| !definitions.contains(key))
            .collect();
        println!(
            "files {files}, markers {}, without target {}, slowest {slowest:?}, crashed {crashed:?}",
            markers.len(),
            missing.len()
        );
        let kinds = [
            ("mb-xml#", true),
            ("mb-xml#", false),
            ("mb-java#", true),
            ("mb-java#", false),
        ];
        for (prefix, member) in kinds {
            let of_kind: Vec<_> = missing
                .iter()
                .filter(|(key, _)| key.starts_with(prefix) && key.contains(':') == member)
                .collect();
            println!("  {prefix} member={member}: {}", of_kind.len());
            for (key, file) in of_kind
                .iter()
                .filter(|(k, _)| !k.contains("ObjectMapper"))
                .take(6)
            {
                println!("    {file}: {key}");
            }
        }
        assert!(crashed.is_empty());
    }

    #[test]
    fn a_statement_marker_sits_on_its_tag() {
        let _host = openidea_plugin::mock::MockHost::install();
        let xml = "<mapper namespace=\"a.B\">\n<select\n  id=\"x\">SELECT 1</select></mapper>";
        assert_eq!(
            keys("/p/B.xml", xml),
            [
                ("mb-java#a.B".to_owned(), 0),
                ("mb-java#a.B:x".to_owned(), 1)
            ]
        );
    }
}
