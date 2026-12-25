//! 重命名联动：Java Mapper 方法与 XML 语句 id 一起改名。
use openidea_plugin::providers::{Document, PrepareRename, RenameProvider};
use openidea_plugin::{Error, Position, TextEdit, host};

use crate::java::parse_java;
use crate::project::find_java_by_namespace;
use crate::text::{byte_at, range};
use crate::xml::{MapperXml, parse_mapper};

#[derive(Default)]
pub struct MybatisRename;

/// 光标所在的 Mapper 方法名或 XML 语句 id。
enum Target {
    Method {
        name: String,
        start: usize,
        end: usize,
    },
    Statement {
        id: String,
        start: usize,
        end: usize,
    },
}

impl RenameProvider for MybatisRename {
    fn prepare_rename(&mut self, doc: &Document, at: Position) -> Option<PrepareRename> {
        let byte = byte_at(&doc.text, at)?;
        let target = target_at(doc, byte)?;
        let (name, start, end) = match target {
            Target::Method { name, start, end } => (name, start, end),
            Target::Statement { id, start, end } => (id, start, end),
        };
        Some(PrepareRename {
            range: range(&doc.text, start, end),
            placeholder: Some(name),
        })
    }

    fn rename(
        &mut self,
        doc: &Document,
        at: Position,
        new_name: &str,
    ) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        if new_name.trim().is_empty()
            || new_name.chars().any(|c| !(c.is_alphanumeric() || c == '_'))
        {
            return Err(Error::Invalid(tr!(
                "新名称只能包含字母、数字和下划线",
                "The new name can only contain letters, digits and underscores"
            )));
        }
        let Some(byte) = byte_at(&doc.text, at) else {
            return Ok(Vec::new());
        };
        let Some(project) = host::project_of(&doc.path) else {
            return Ok(Vec::new());
        };
        let Some(target) = target_at(doc, byte) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        match target {
            // Java 侧改名由语言服务器负责，这里只补 XML 语句 id。
            Target::Method { name, .. } => {
                let Some(java) = parse_java(&doc.text) else {
                    return Ok(Vec::new());
                };
                let (Some(xml_path), Some(xml)) = crate::project::find_xml(&project, &java) else {
                    return Ok(Vec::new());
                };
                let Ok(text) = project.read_file(&xml_path) else {
                    return Ok(Vec::new());
                };
                if let Some(stmt) = xml.statement(&name)
                    && let Some(id) = stmt.attr("id")
                {
                    out.push((
                        xml_path,
                        vec![TextEdit {
                            range: range(&text, id.value_start, id.value_end),
                            text: new_name.to_owned(),
                        }],
                    ));
                }
            }
            Target::Statement { id, .. } => {
                let Some(xml) = parse_mapper(&doc.text) else {
                    return Ok(Vec::new());
                };
                let Some(ns) = xml.namespace.as_deref() else {
                    return Ok(Vec::new());
                };
                let Some((java_path, java_text)) = find_java_by_namespace(&project, ns) else {
                    return Ok(Vec::new());
                };
                let Some(java) = parse_java(&java_text) else {
                    return Ok(Vec::new());
                };
                if let Some(method) = java.methods.iter().find(|method| method.name == id) {
                    out.push((
                        java_path,
                        vec![TextEdit {
                            range: range(&java_text, method.name_start, method.name_end),
                            text: new_name.to_owned(),
                        }],
                    ));
                }
            }
        }
        Ok(out)
    }
}

fn target_at(doc: &Document, byte: usize) -> Option<Target> {
    if doc.language == "java" {
        let java = parse_java(&doc.text)?;
        if !java.is_mapper() {
            return None;
        }
        let method = java
            .methods
            .iter()
            .find(|method| byte >= method.name_start && byte < method.name_end)?;
        return Some(Target::Method {
            name: method.name.clone(),
            start: method.name_start,
            end: method.name_end,
        });
    }
    if doc.language == "xml" {
        let xml: MapperXml = parse_mapper(&doc.text)?;
        for stmt in &xml.statements {
            let Some(id) = stmt.attr("id") else {
                continue;
            };
            if byte >= id.value_start && byte < id.value_end {
                return Some(Target::Statement {
                    id: id.value.clone(),
                    start: id.value_start,
                    end: id.value_end,
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn document(mock: &MockHost) -> Document {
        mock.provider_document().unwrap()
    }

    #[test]
    fn renaming_java_method_adds_xml_statement_edit() {
        let mock = MockHost::install();
        let java = "package example; @Mapper interface DemoMapper { void find(); }";
        mock.add_file("/project/DemoMapper.xml", "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">SELECT 1</select></mapper>");
        mock.open_editor("/project/DemoMapper.java", "java", java, &[]);
        let doc = document(&mock);
        let at = range(java, java.find("find").unwrap(), java.len()).start;
        assert!(MybatisRename.prepare_rename(&doc, at).is_some());
        let edits = MybatisRename.rename(&doc, at, "findAll").unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].1[0].text, "findAll");
        // 把插件给出的编辑真正应用到 XML，确认落点只替换语句 id。
        let xml = mock
            .invocation()
            .project()
            .unwrap()
            .read_file("/project/DemoMapper.xml")
            .unwrap();
        assert!(apply(&xml, &edits[0].1[0]).contains("id=\"findAll\""));
    }

    #[test]
    fn renaming_xml_statement_id_adds_java_method_edit() {
        let mock = MockHost::install();
        let java = "package example; @Mapper interface DemoMapper { void find(); }";
        mock.add_file("/project/DemoMapper.java", java);
        let xml = "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">SELECT 1</select></mapper>";
        mock.open_editor("/project/DemoMapper.xml", "xml", xml, &[]);
        let doc = document(&mock);
        let at = range(xml, xml.find("find").unwrap(), xml.len()).start;
        let edits = MybatisRename.rename(&doc, at, "findAll").unwrap();
        assert_eq!(edits.len(), 1);
        assert!(edits[0].0.ends_with("DemoMapper.java"));
        let source = apply(java, &edits[0].1[0]);
        assert_eq!(
            source,
            "package example; @Mapper interface DemoMapper { void findAll(); }"
        );
    }

    /// 用插件返回的 range/text 重放一次编辑，验证最终文本。
    fn apply(source: &str, edit: &TextEdit) -> String {
        let start = openidea_plugin::text::offset(source, edit.range.start).unwrap();
        let end = openidea_plugin::text::offset(source, edit.range.end).unwrap();
        format!("{}{}{}", &source[..start], edit.text, &source[end..])
    }
}
