//! 找 Mapper 的 XML。
use crate::project::paths::is_build_output;
use crate::syntax::java::JavaType;
use crate::syntax::xml::{MapperXml, XmlNode, parse_mapper};
use openidea_plugin::{Error, Location, Project, TextMatch, TextQuery};
use std::cell::RefCell;
use std::collections::HashMap;

/// 找 Mapper 对应的 XML：先按接口名，再按 namespace 校验。有好几个时见 [`find_xmls`]。
pub fn find_xml(project: &Project, java: &JavaType) -> (Option<String>, Option<MapperXml>) {
    // 定义跳转只有 50ms 软超时：同名文件查宿主的文件索引就有，通常不用全文搜索。
    let mut named = same_named_xmls(project, &java.fqn);
    if !named.files.is_empty() {
        let file = named.files.swap_remove(0);
        return (Some(file.path), Some(file.xml));
    }
    let mut fallback = None;
    for path in xml_candidates(project, java) {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        let Some(xml) = parse_mapper(&text) else {
            continue;
        };
        if xml.namespace.as_deref() == Some(java.fqn.as_str()) {
            return (Some(path), Some(xml));
        }
        fallback = fallback.or(Some(xml));
    }
    (None, fallback)
}

/// 一个 Mapper XML。
#[derive(Debug)]
pub struct XmlFile {
    pub path: String,
    pub text: String,
    pub xml: MapperXml,
}

impl XmlFile {
    pub fn location(&self, start: usize, end: usize) -> Location {
        Location {
            path: self.path.clone(),
            range: crate::syntax::text::range(&self.text, start, end),
        }
    }
}

/// 同一个 namespace 的 XML。
#[derive(Debug, Default)]
pub struct XmlFiles {
    pub files: Vec<XmlFile>,
    /// 有属于它的文件读不出来（多半正在编辑），或搜索没做完；这时不能说「没有」。
    pub incomplete: bool,
}

impl XmlFiles {
    fn read(project: &Project, namespace: &str, mut paths: Vec<String>) -> Self {
        paths.sort();
        paths.dedup();
        let root = project.root().unwrap_or_default();
        let mut out = Self::default();
        for path in paths {
            if is_build_output(&root, &path) {
                continue;
            }
            let Ok(text) = project.read_file(&path) else {
                continue;
            };
            match parse_mapper(&text) {
                Some(xml) if xml.namespace.as_deref() == Some(namespace) => {
                    out.files.push(XmlFile { path, text, xml });
                }
                None if text.contains("<mapper") && text.contains(namespace) => {
                    out.incomplete = true;
                }
                _ => {}
            }
        }
        out
    }

    /// 带这个 id 的标签；同一个 id 可以按 `databaseId` 写几份。
    pub fn with_id<'a>(
        &'a self,
        kind: crate::syntax::xml::RefKind,
        id: &'a str,
    ) -> impl Iterator<Item = (&'a XmlFile, &'a XmlNode)> {
        self.files.iter().flat_map(move |file| {
            let nodes = file.xml.targets(kind).iter();
            nodes
                .filter(move |node| node.attr_value("id") == Some(id))
                .map(move |node| (file, node))
        })
    }

    pub fn has_statement(&self, id: &str) -> bool {
        self.files.iter().any(|f| f.xml.statement(id).is_some())
    }
}

/// 和接口同名的 XML。只查宿主的文件索引，不搜索文件内容，可以在每次编辑时用。
pub fn same_named_xmls(project: &Project, namespace: &str) -> XmlFiles {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let paths = project
        .find_files(&format!("**/{simple}.xml"), 20)
        .unwrap_or_default();
    XmlFiles::read(project, namespace, paths)
}

/// 一个 namespace 的全部 XML：自动生成的、手写的、按数据库分的可以各有一个，MyBatis 会合在一起。
pub fn find_xmls(project: &Project, namespace: &str) -> XmlFiles {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let mut paths = project
        .find_files(&format!("**/{simple}.xml"), 20)
        .unwrap_or_default();
    let found = cached_search(project, namespace, &["*.xml"]);
    paths.extend(found.iter().flatten().map(|hit| hit.location.path.clone()));
    let mut out = XmlFiles::read(project, namespace, paths);
    out.incomplete |= found.is_err();
    out
}

/// 全文搜索，按磁盘上的变化缓存：检查和代码操作在每次编辑、每次移动光标时都会来问。
/// 文件内容仍要重新读，这里只记哪些文件里有。
pub fn cached_search(
    project: &Project,
    pattern: &str,
    include: &[&str],
) -> Result<Vec<TextMatch>, Error> {
    type Found = HashMap<(String, String), Vec<TextMatch>>;
    thread_local! {
        /// 项目根路径 + generation + 搜索结果。
        static CACHE: RefCell<(String, u64, Found)> = RefCell::default();
    }
    let version = project.root().ok().zip(project.generation().ok());
    let key = (pattern.to_owned(), include.join(","));
    let cached = version.as_ref().and_then(|(root, generation)| {
        CACHE.with_borrow_mut(|(cached_root, cached_generation, found)| {
            if (&*cached_root, &*cached_generation) != (root, generation) {
                found.clear();
                (*cached_root, *cached_generation) = (root.clone(), *generation);
            }
            found.get(&key).cloned()
        })
    });
    if let Some(cached) = cached {
        return Ok(cached);
    }
    let query = TextQuery {
        pattern: pattern.to_owned(),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: include.iter().map(|&glob| glob.to_owned()).collect(),
        exclude: vec![],
    };
    let found = project.search_text(&query, 1_000)?.matches;
    if version.is_some() {
        CACHE.with_borrow_mut(|(.., cache)| cache.insert(key, found.clone()));
    }
    Ok(found)
}

/// 候选的 Mapper XML 路径：优先索引搜 namespace，其次按接口名找同名文件。
pub fn xml_candidates(project: &Project, java: &JavaType) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 宿主索引里直接搜 namespace，命中即文件路径。
    let query = TextQuery {
        pattern: format!("\"{}\"", java.fqn),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.xml".into()],
        exclude: vec![],
    };
    if let Ok(found) = project.search_text(&query, 20) {
        for m in found.matches {
            out.push(m.location.path);
        }
    }
    // 同名的 XML 也可能是目标（namespace 写法不同或索引未收录）。
    if let Ok(paths) = project.find_files(&format!("**/{}.xml", java.name), 20) {
        out.extend(paths);
    }
    out.sort();
    out.dedup();
    out
}

pub fn find_xml_text(
    project: &openidea_plugin::Project,
    java: &JavaType,
) -> Option<(String, String)> {
    let (path, _) = find_xml(project, java);
    let path = path?;
    let text = project.read_file(&path).ok()?;
    Some((path, text))
}
