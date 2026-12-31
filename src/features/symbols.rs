//! 文件结构。
use crate::syntax::java::parse_java;
use crate::syntax::text::Lines;
use crate::syntax::xml::parse_mapper;
use openidea_plugin::providers::Document;

pub fn xml_symbols(doc: &Document) -> Vec<openidea_plugin::language_features::DocumentSymbol> {
    use openidea_plugin::language_features::DocumentSymbol;
    let Some(xml) = parse_mapper(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    xml.statements
        .iter()
        .filter_map(|s| {
            let id = s.attr("id")?;
            Some(DocumentSymbol {
                name: id.value.clone(),
                detail: s.tag.clone(),
                kind: "method".into(),
                range: lines.range(s.start, s.end),
                selection_range: lines.range(id.value_start, id.value_end),
                parent: None,
            })
        })
        .collect()
}

pub fn java_symbols(doc: &Document) -> Vec<openidea_plugin::language_features::DocumentSymbol> {
    use openidea_plugin::language_features::DocumentSymbol;
    let Some(java) = parse_java(&doc.text) else {
        return Vec::new();
    };
    let lines = Lines::new(&doc.text);
    java.methods
        .iter()
        .map(|m| DocumentSymbol {
            name: m.name.clone(),
            detail: m.return_type.clone(),
            kind: "method".into(),
            range: lines.range(m.start, m.end),
            selection_range: lines.range(m.name_start, m.name_end),
            parent: None,
        })
        .collect()
}
