//! 「Wrapper 还原」页。
use crate::project::java_files::find_java_from;
use openidea_plugin::{Error, Invocation};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::collections::{HashMap, HashSet};

/// 收集 Wrapper 候选源文件：优先当前 Java 编辑器，其次扫描项目内包含 Wrapper 的文件。
pub fn wrapper_sources(params: &Value, ctx: &Invocation) -> Vec<(String, String)> {
    let mut files = Vec::new();
    if let Some(path) = params["path"].as_str().filter(|path| !path.is_empty())
        && let Some(project) = ctx.project()
        && let Ok(text) = project.read_file(path)
    {
        files.push((path.to_owned(), text));
        return files;
    }
    if let Some(editor) = ctx.editor()
        && editor.language() == "java"
        && let Ok(doc) = editor.document()
        && [
            "Wrapper",
            "lambdaQuery",
            "lambdaUpdate",
            "query().",
            "update().",
        ]
        .iter()
        .any(|word| doc.text.contains(word))
    {
        files.push((editor.path(), doc.text));
        return files;
    }
    let Some(project) = ctx.project() else {
        return files;
    };
    // 用宿主文本搜索先筛出含 Wrapper 的文件，避免逐个读取项目里所有 Java。
    let query = openidea_plugin::TextQuery {
        pattern: r"(Query|Update)Wrapper\b|\blambda(Query|Update)\(|\b(query|update)\(\)\s*\."
            .into(),
        regex: true,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.java".into()],
        exclude: vec![],
    };
    let mut candidates: Vec<String> = project
        .search_text(&query, 10_000)
        .map(|found| found.matches)
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.location.path)
        .collect();
    candidates.sort();
    candidates.dedup();
    for path in candidates.into_iter().take(1_000) {
        if let Ok(text) = project.read_file(&path) {
            files.push((path, text));
        }
    }
    files
}

/// 解析项目里实体类的表名与列映射，供 Wrapper 列名还原使用。
///
/// `path` 是写 Wrapper 的文件：同名实体按它的 import 区分。
pub fn wrapper_entities(
    project: &openidea_plugin::Project,
    names: &BTreeSet<String>,
    path: &str,
) -> HashMap<String, crate::sql::wrapper::entity::EntityInfo> {
    let source = project
        .read_file(path)
        .ok()
        .and_then(|text| crate::syntax::java::parse_java(&text));
    let mut map = HashMap::new();
    for name in names {
        let Some((_, ty)) = find_java_from(project, name, source.as_ref()) else {
            continue;
        };
        let mut info = crate::sql::wrapper::entity::entity_info(&ty);
        // id、逻辑删除等公共字段多半在父类里。
        let mut child = ty;
        for _ in 0..8 {
            let parent = child
                .superclass
                .as_deref()
                .and_then(|parent| find_java_from(project, parent, Some(&child)));
            let Some((_, parent)) = parent else {
                break;
            };
            info.add_fields(&parent);
            child = parent;
        }
        map.insert(name.clone(), info);
    }
    map
}

pub fn analyze_wrappers(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let sources = wrapper_sources(params, ctx);
    let mut chains = Vec::new();
    for (path, text) in &sources {
        chains.extend(crate::sql::wrapper::analyze::analyze(text, path));
    }
    Ok(json!({
        "chains": chains.iter().map(crate::sql::wrapper::chain::Chain::to_json).collect::<Vec<_>>(),
        "files": sources.iter().map(|(path, _)| path).collect::<Vec<_>>(),
    }))
}

pub fn render_wrapper(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let chain = crate::sql::wrapper::chain::Chain::from_json(&params["chain"])
        .ok_or_else(|| Error::Invalid(tr!("缺少 Wrapper 链数据", "The wrapper data is missing")))?;
    let disabled: HashSet<String> = params["disabled"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut names = BTreeSet::new();
    names.insert(chain.entity.clone());
    let entities = ctx
        .project()
        .map(|project| wrapper_entities(&project, &names, &chain.path))
        .unwrap_or_default();
    let result = crate::sql::wrapper::render::render(&chain, &entities, &disabled);
    Ok(result.to_json())
}
