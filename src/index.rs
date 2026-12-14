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
        return Edges::default();
    }
    let mut edges = Edges::default();
    for method in &java.methods {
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
    let Some(xml) = parse_mapper(&doc.text) else {
        return Edges::default();
    };
    let Some(ns) = xml.namespace.as_deref() else {
        return Edges::default();
    };
    let mut edges = Edges::default();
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
            range: crate::text::range(&doc.text, id.value_start, id.value_end),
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
        assert_eq!(
            edges.markers[0].key,
            marker_key("mb-xml", "AreaMapper", "selectProvince")
        );
        // 同一键若在 Java 侧也有定义，宿主导航会优先返回 Java 自身而非 XML。
        assert!(edges.definitions.iter().all(|a| a.key != key));
    }

    #[test]
    fn xml_statement_references_java_method_definition() {
        let xml = r#"<mapper namespace="AreaMapper"><select id="selectProvince">SELECT 1</select></mapper>"#;
        let doc = Document {
            path: "/project/AreaMapper.xml".into(),
            text: xml.into(),
            symbols: vec![],
        };
        let edges = MybatisIndexer.index(&doc);
        let key = statement_key("AreaMapper", "selectProvince");
        assert_eq!(edges.definitions[0].key, key);
        assert_eq!(
            edges.references[0].key,
            method_key("AreaMapper", "selectProvince")
        );
        assert_eq!(
            edges.markers[0].key,
            marker_key("mb-java", "AreaMapper", "selectProvince")
        );
        assert!(edges.references[0].key != edges.definitions[0].key);
    }
}
