//! 重命名联动：Java Mapper 方法、XML 语句 id 和引用它的 `select="…"` 一起改名，接口改名时改 namespace。
//! `<sql>`、`<resultMap>` 的 id 和引用它们的地方也一起改。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::providers::{Document, PrepareRename, RenameProvider};
use openidea_plugin::{Error, NotificationLevel, Position, Project, TextEdit, TextQuery, host};

use crate::project::java_files::{JavaFile, find_java_from};
use crate::project::paths::is_build_output;
use crate::syntax::java::{JavaType, parse_java};
use crate::syntax::text::{Lines, byte_at, range};
use crate::syntax::xml::{RefKind, parse_mapper};

#[derive(Default)]
pub struct MybatisRename;

/// 光标所在的、和 XML 有关的名字。
enum Target {
    /// Mapper 方法名、XML 里的 id，或引用它的 `select="…"`、`refid="…"`、`resultMap="…"`。
    Id {
        kind: RefKind,
        namespace: String,
        id: String,
        start: usize,
        end: usize,
    },
    /// Mapper 接口名。
    Mapper { fqn: String },
}

type Edits = BTreeMap<String, Vec<TextEdit>>;

impl RenameProvider for MybatisRename {
    fn prepare_rename(&mut self, doc: &Document, at: Position) -> Option<PrepareRename> {
        // 宿主在语言服务器不能改名时才来问。Java 的声明和调用要靠它改，
        // 这时答应下来就只会改 XML，两边反而对不上。
        if doc.language != "xml" {
            return None;
        }
        let byte = byte_at(&doc.text, at)?;
        let Target::Id { id, start, end, .. } = target_at(doc, byte)? else {
            return None;
        };
        Some(PrepareRename {
            range: range(&doc.text, start, end),
            placeholder: Some(id),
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
        let mut edits = Edits::new();
        match target {
            Target::Id {
                kind,
                namespace,
                id,
                ..
            } => {
                rename_id(&project, kind, &namespace, &id, new_name, &mut edits)?;
                // Java 侧改名由语言服务器负责；从 XML 改名时没有它，这里只能改接口里的声明。
                if kind == RefKind::Statement && doc.language == "xml" {
                    rename_declaration(&project, &namespace, &id, new_name, &mut edits);
                }
            }
            Target::Mapper { fqn } => rename_namespace(&project, &fqn, new_name, &mut edits)?,
        }
        Ok(edits.into_iter().collect())
    }
}

/// XML 里的 id（语句可以按 `databaseId` 写几份、分在几个文件里）和引用它的地方。
fn rename_id(
    project: &Project,
    kind: RefKind,
    namespace: &str,
    id: &str,
    new_name: &str,
    out: &mut Edits,
) -> Result<(), Error> {
    let mut broken = Vec::new();
    for path in xml_files_with(project, namespace, id, id)? {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        let Some(xml) = parse_mapper(&text) else {
            if text.contains("<mapper") && text.contains(namespace) {
                broken.push(path);
            }
            continue;
        };
        let own = xml.namespace.as_deref().unwrap_or("");
        let ids = xml.targets(kind).iter().filter_map(|node| node.attr("id"));
        let ids = ids
            .filter(|attr| own == namespace && attr.value == id)
            .map(|attr| (attr.value_start, attr.value_end));
        let references = xml.references().into_iter();
        let references = references
            .filter(|r| r.kind == kind && r.id == id)
            .filter(|r| r.namespace.unwrap_or(own) == namespace)
            .map(|r| (r.id_start, r.end));
        let lines = Lines::new(&text);
        let edits: Vec<_> = ids
            .chain(references)
            .map(|(start, end)| TextEdit {
                range: lines.range(start, end),
                text: new_name.to_owned(),
            })
            .collect();
        if !edits.is_empty() {
            out.insert(path, edits);
        }
    }
    if !broken.is_empty() {
        host::notify(
            NotificationLevel::Warning,
            "MyBatisX",
            &tr!(
                "这些 XML 有语法错误，里面的 {id} 不会改名：{}",
                "These XML files are not valid, so {id} is not renamed in them: {}",
                broken.join(", ")
            ),
        );
    }
    Ok(())
}

/// 接口里有 SQL 的那个声明；同名的 default 重载是另一个方法。
fn rename_declaration(
    project: &Project,
    namespace: &str,
    id: &str,
    new_name: &str,
    out: &mut Edits,
) {
    let Some(mapper) = JavaFile::of_namespace(project, namespace) else {
        return;
    };
    let mut methods = mapper.java.methods.iter();
    let Some(method) = methods.find(|m| m.is_abstract() && m.name == id) else {
        return;
    };
    let edit = TextEdit {
        range: range(&mapper.text, method.name_start, method.name_end),
        text: new_name.to_owned(),
    };
    out.insert(mapper.path.clone(), vec![edit]);
    let calls = files_calling(project, &mapper.java, id);
    if calls > 0 {
        host::notify(
            NotificationLevel::Warning,
            "MyBatisX",
            &tr!(
                "{calls} 个 Java 文件可能在调用 {id}，从 XML 改名不会改这些调用。要一起改，请改在接口 {} 的方法上重命名",
                "{calls} Java files may call {id}. Renaming from the XML does not change these calls. To change them too, rename the method in the interface {} instead",
                mapper.java.name
            ),
        );
    }
}

/// 提到这个接口、又有 `.id(` 或 `::id` 的 Java 文件数。
fn files_calling(project: &Project, mapper: &JavaType, id: &str) -> usize {
    let hits = search_word(project, id, "*.java").unwrap_or_default();
    let (call, reference) = (format!(".{id}("), format!("::{id}"));
    let paths: BTreeSet<_> = hits
        .into_iter()
        .filter(|hit| hit.line.contains(&call) || hit.line.contains(&reference))
        .map(|hit| hit.location.path)
        .collect();
    paths
        .iter()
        .filter_map(|path| project.read_file(path).ok())
        .filter(|text| text.contains(mapper.name.as_str()))
        .count()
}

/// Mapper XML 里写着接口全名的地方：namespace、`select="a.UserMapper.find"`、`<cache-ref>`。
fn rename_namespace(
    project: &Project,
    fqn: &str,
    new_name: &str,
    out: &mut Edits,
) -> Result<(), Error> {
    let simple = fqn.rsplit('.').next().unwrap_or(fqn);
    for path in xml_files_with(project, fqn, simple, fqn)? {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        if !text.contains("<mapper") {
            continue;
        }
        let lines = Lines::new(&text);
        let edits: Vec<_> = text
            .match_indices(fqn)
            .filter(|&(at, _)| {
                // 只要完整的名字，`a.UserMapper` 不能改到 `a.UserMapperExt` 或 `x.a.UserMapper`。
                let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
                !text[..at].ends_with(|c: char| part(c) || c == '.')
                    && !text[at + fqn.len()..].starts_with(|c: char| part(c) && c != '$')
            })
            .map(|(at, _)| TextEdit {
                range: lines.range(at + fqn.len() - simple.len(), at + fqn.len()),
                text: new_name.to_owned(),
            })
            .collect();
        if !edits.is_empty() {
            out.insert(path, edits);
        }
    }
    Ok(())
}

/// 属性值以 `value` 开头或结尾的 XML，加上和接口同名的；`word` 是其中要搜索的单词。
fn xml_files_with(
    project: &Project,
    namespace: &str,
    word: &str,
    value: &str,
) -> Result<BTreeSet<String>, Error> {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let mut paths: BTreeSet<_> = project
        .find_files(&format!("**/{simple}.xml"), 20)?
        .into_iter()
        .collect();
    // `list` 这样的词到处都是，先按引号筛掉，不必把项目里的 XML 都解析一遍。
    let quoted = [
        format!("{value}\""),
        format!("{value}'"),
        format!("\"{value}"),
        format!("'{value}"),
    ];
    let hits = search_word(project, word, "*.xml")?
        .into_iter()
        .filter(|hit| quoted.iter().any(|value| hit.line.contains(value.as_str())));
    paths.extend(hits.map(|hit| hit.location.path));
    let root = project.root().unwrap_or_default();
    paths.retain(|path| !is_build_output(&root, path));
    Ok(paths)
}

fn search_word(
    project: &Project,
    word: &str,
    include: &str,
) -> Result<Vec<openidea_plugin::TextMatch>, Error> {
    let query = TextQuery {
        pattern: word.to_owned(),
        regex: false,
        case_sensitive: true,
        whole_word: true,
        include: vec![include.to_owned()],
        exclude: vec![],
    };
    Ok(project.search_text(&query, 10_000)?.matches)
}

fn target_at(doc: &Document, byte: usize) -> Option<Target> {
    match doc.language.as_str() {
        "java" => java_target(doc, byte),
        "xml" => {
            let xml = parse_mapper(&doc.text)?;
            let namespace = xml.namespace.as_deref()?;
            let ids = RefKind::ALL.into_iter().flat_map(|kind| {
                let ids = xml.targets(kind).iter().filter_map(|node| node.attr("id"));
                ids.map(move |id| {
                    let name = id.value.as_str();
                    (kind, namespace, name, id.value_start, id.value_end)
                })
            });
            let references = xml.references().into_iter().map(|r| {
                let namespace = r.namespace.unwrap_or(namespace);
                (r.kind, namespace, r.id, r.id_start, r.end)
            });
            let (kind, namespace, id, start, end) = ids
                .chain(references)
                .find(|&(.., start, end)| byte >= start && byte < end)?;
            Some(Target::Id {
                kind,
                namespace: namespace.to_owned(),
                id: id.to_owned(),
                start,
                end,
            })
        }
        _ => None,
    }
}

fn java_target(doc: &Document, byte: usize) -> Option<Target> {
    let java = parse_java(&doc.text)?;
    if java.is_mapper() {
        if byte >= java.name_start && byte < java.name_end {
            return Some(Target::Mapper { fqn: java.fqn });
        }
        let mut methods = java.methods.iter();
        if let Some(method) = methods.find(|m| byte >= m.name_start && byte < m.name_end) {
            // 改 default 重载的名字，不影响抽象方法对应的语句。
            return method.is_abstract().then(|| Target::Id {
                kind: RefKind::Statement,
                namespace: java.fqn.clone(),
                id: method.name.clone(),
                start: method.name_start,
                end: method.name_end,
            });
        }
    }
    // 在用到接口的地方（字段类型、import）改名，也是改这个接口。
    let (start, end) = crate::syntax::text::ident_span(&doc.text, byte)?;
    let masked = crate::syntax::text::mask_java(&doc.text);
    let word = &masked[start..end];
    let is_type = word.starts_with(char::is_uppercase) && !masked[end..].starts_with('(');
    if !is_type {
        return None;
    }
    let (_, mapper) = find_java_from(&host::project_of(&doc.path)?, word, Some(&java))?;
    mapper
        .is_mapper()
        .then_some(Target::Mapper { fqn: mapper.fqn })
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
        assert!(
            MybatisRename.prepare_rename(&doc, at).is_none(),
            "Java 由语言服务器改"
        );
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
    fn renaming_xml_statement_id_changes_both_sides() {
        let mock = MockHost::install();
        let java = "package example; @Mapper interface DemoMapper { void find(); }";
        mock.add_file("/project/DemoMapper.java", java);
        let xml = "<mapper namespace=\"example.DemoMapper\"><select id=\"find\">SELECT 1</select></mapper>";
        mock.open_editor("/project/DemoMapper.xml", "xml", xml, &[]);
        let doc = document(&mock);
        let at = range(xml, xml.find("find").unwrap(), xml.len()).start;
        let edits = MybatisRename.rename(&doc, at, "findAll").unwrap();
        assert_eq!(edits.len(), 2);
        assert!(edits[0].0.ends_with("DemoMapper.java"));
        assert!(apply(xml, &edits[1].1[0]).contains("id=\"findAll\""));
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
