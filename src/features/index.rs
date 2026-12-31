//! 后台文档索引：把 Mapper 方法和 XML 语句连成项目级关联。
//!
//! 不登记 `#{}` 参数：宿主重命名时会把同名关联的整个表达式一起替换，改 `#{user.name}` 会毁掉 `#{user.id}`。
use openidea_plugin::indexing::{Anchor, Document, DocumentIndexer, Edges};

use crate::syntax::java::parse_java;
use crate::syntax::text::Lines;
use crate::syntax::xml::{MapperXml, RefKind, parse_mapper};

/// 宿主每个文件最多收这么多定义和引用，超过时整个文件都不要。
const MAX_EDGES: usize = 4096;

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
    let lines = Lines::new(&doc.text);
    let mut edges = Edges::default();
    // 接口名 ↔ `<mapper>` 标签；注入字段也跳到这里。
    let name = lines.range(java.name_start, java.name_end);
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
        let name = lines.range(method.name_start, method.name_end);
        edges.definitions.push(Anchor {
            key: method_key(&java.fqn, &method.name),
            range: name,
        });
        let key = target_key(RefKind::Statement, &java.fqn, &method.name);
        edges.references.push(Anchor {
            key: key.clone(),
            range: name,
        });
        edges.markers.push(Anchor { key, range: name });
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
    crate::features::file_icons::xml_seen(&doc.path, namespace.is_some());
    let (Some(xml), Some(ns)) = (&xml, namespace) else {
        return Edges::default();
    };
    let lines = Lines::new(&doc.text);
    let mut edges = Edges::default();
    // 只给一个位置：图标跳得到，但不能在这里改名——接口的文件名和 Java 代码改不到，只改 XML 会断开。
    edges.definitions.push(Anchor {
        key: type_key("mb-xml", ns),
        range: lines.range(xml.namespace_start, xml.namespace_start),
    });
    if let Some(tag) = doc.text[..xml.namespace_start].rfind("<mapper") {
        edges.markers.push(Anchor {
            key: type_key("mb-java", ns),
            range: lines.range(tag, tag + "<mapper".len()),
        });
    }
    for kind in RefKind::ALL {
        for id in xml.targets(kind).iter().filter_map(|node| node.attr("id")) {
            edges.definitions.push(Anchor {
                key: target_key(kind, ns, &id.value),
                range: lines.range(id.value_start, id.value_end),
            });
        }
    }
    // `refid`、`resultMap`、`extends`、`select`：跳到被引用的标签，改名时也一起改。
    // 只登记 id 那一段：宿主改名时替换整个区间，不能把 namespace 一起换掉。
    for reference in xml.references() {
        let namespace = reference.namespace.unwrap_or(ns);
        edges.references.push(Anchor {
            key: target_key(reference.kind, namespace, reference.id),
            range: lines.range(reference.id_start, reference.end),
        });
    }
    for stmt in &xml.statements {
        let Some(id) = stmt.attr("id") else { continue };
        let key = method_key(ns, &id.value);
        edges.references.push(Anchor {
            key: key.clone(),
            range: lines.range(id.value_start, id.value_end),
        });
        edges.markers.push(Anchor {
            key,
            // 图标放在标签那一行：id 可能写在下一行。
            range: lines.range(stmt.start, stmt.start + 1),
        });
    }
    let uses = use_edges(doc, xml, ns, &lines);
    let count = |edges: &Edges| edges.definitions.len() + edges.references.len();
    if count(&edges) + count(&uses) <= MAX_EDGES {
        edges.definitions.extend(uses.definitions);
        edges.references.extend(uses.references);
    }
    edges
}

/// 从 `<sql id>`、`<resultMap id>` 跳回用到它的地方。
///
/// 现找要搜索整个项目，大项目里第一次会超过宿主的 50 毫秒，点了没有反应，所以也由索引记着。
/// 语句的 id 跳到 Java 方法，不在此列。
fn use_edges(doc: &Document, xml: &MapperXml, ns: &str, lines: &Lines) -> Edges {
    let mut edges = Edges::default();
    for (reference, at) in xml.uses() {
        let (kind, id) = (reference.kind, reference.id);
        if kind == RefKind::Statement {
            continue;
        }
        // 文件里自己有的单独记：别的模块里可能有同一个 Mapper 的拷贝，两份各用各的。
        let mut owner = reference.namespace.unwrap_or(ns);
        if owner == ns && xml.defines(kind, id) {
            owner = &doc.path;
        }
        edges.definitions.push(Anchor {
            key: use_key(kind, owner, id),
            range: lines.range(at, at),
        });
    }
    for kind in [RefKind::ResultMap, RefKind::Fragment] {
        for id in xml.targets(kind).iter().filter_map(|node| node.attr("id")) {
            for owner in [doc.path.as_str(), ns] {
                edges.references.push(Anchor {
                    key: use_key(kind, owner, &id.value),
                    range: lines.range(id.value_start, id.value_end),
                });
            }
        }
    }
    edges
}

/// 普通类里注入的 Mapper 字段（`@Autowired`、`@Resource` 或构造器注入）：标到 Mapper 接口。
/// 目标不存在的键宿主不会画图标，所以这里只按类型名初筛。
fn injected_mappers(doc: &Document, java: &crate::syntax::java::JavaType) -> Edges {
    let mut edges = Edges::default();
    if java.kind != "class" {
        return edges;
    }
    let lines = Lines::new(&doc.text);
    let masked = crate::syntax::text::mask_java(&doc.text);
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
                range: lines.range(field.name_start, field.name_end),
            });
        }
    }
    edges
}

fn type_key(direction: &str, fqn: &str) -> String {
    format!("{direction}#{fqn}")
}

/// Java 与 XML 分别占用独立的定义键，使双方的引用只指向对端，不会跳回自身。
///
/// 图标和跳转共用一个键：宿主一个项目只收 20 万条关联，大项目里每个方法、每条语句登记两次就放不下了。
fn method_key(namespace: &str, name: &str) -> String {
    format!("mb-java#{namespace}:{name}")
}

fn target_key(kind: RefKind, namespace: &str, id: &str) -> String {
    match kind {
        RefKind::Statement => format!("mb-xml#{namespace}:{id}"),
        RefKind::ResultMap => format!("{namespace}#map:{id}"),
        RefKind::Fragment => format!("{namespace}#sql:{id}"),
    }
}

fn use_key(kind: RefKind, owner: &str, id: &str) -> String {
    format!("use:{}", target_key(kind, owner, id))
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
        let key = target_key(RefKind::Statement, "AreaMapper", "selectProvince");
        assert_eq!(edges.references.len(), 1);
        assert_eq!(edges.references[0].key, key);
        assert_eq!(edges.markers[0].key, type_key("mb-xml", "AreaMapper"));
        assert_eq!(edges.markers[1].key, key);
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
        let key = target_key(RefKind::Statement, "AreaMapper", "selectProvince");
        assert_eq!(edges.definitions[0].key, type_key("mb-xml", "AreaMapper"));
        assert_eq!(edges.definitions[1].key, key);
        assert_eq!(edges.markers[0].key, type_key("mb-java", "AreaMapper"));
        let method = method_key("AreaMapper", "selectProvince");
        assert_eq!(edges.references[0].key, method);
        assert_eq!(edges.markers[1].key, method);
        assert!(edges.definitions.iter().all(|a| a.key != method));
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
