//! 面板里的 Mapper：先给全部名字，内容由页面一小批一小批地要，点开哪个再取哪个的详情。
//!
//! 插件同一时间只能做一件事，一次读完几千个文件，这期间编辑器的补全和跳转都没有反应；
//! 全部内容放进一条消息，一千多个 Mapper 就超过宿主的 8 MB。
//!
//! 读到哪里由页面记着：插件闲置几分钟会被回收，回收了也能接着读。
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use openidea_plugin::{Error, Invocation, Project, host};
use serde_json::{Value, json};

use crate::project::mappers::{
    MapperFile, MapperXmls, load_mapper, mapper_entity_package, mapper_xmls,
};
use crate::syntax::xml::MapperXml;
use crate::syntax::xml::{node_body, opening_tag_end};

/// 列 Java 文件的上限，免得仓库大得离谱时占满插件的内存。
const MAX_JAVA_FILES: usize = 100_000;
/// 一次请求最多干这么久就先回复，让排队的补全和跳转插进来；没读完的页面会再要。
const BATCH: Duration = Duration::from_millis(40);

/// 上一次的名单：项目键、generation、内容。
type Listed = (String, u64, Value);
/// 已经读过的内容：项目键、generation、路径 → 摘要。
type Read = (String, u64, HashMap<String, Value>);

thread_local! {
    static LISTED: RefCell<Option<Listed>> = const { RefCell::new(None) };
    static READ: RefCell<Option<Read>> = const { RefCell::new(None) };
    /// 出名单时找到的 XML，读内容时接着用，不用每批都搜一遍项目。
    static XMLS: RefCell<Option<(String, Rc<MapperXmls>)>> = const { RefCell::new(None) };
}

/// 检查结果里有文字，换了语言要重新生成。
fn key_of(root: &str) -> String {
    format!("{root}|{}", crate::i18n::is_zh())
}

/// 面板的名单，只搜一次 XML、列一次 Java 文件，不读内容。项目没有改动时用上一次的。
///
/// `refresh` 为真时重新来过（用户点了「刷新索引」）。
pub fn build_snapshot(ctx: &Invocation, refresh: bool) -> Value {
    let Some(project) = ctx.project() else {
        return snapshot("", 0, &[], false, &[]);
    };
    let root = project.root().unwrap_or_default();
    let generation = project.generation().unwrap_or(0);
    let key = key_of(&root);
    if refresh {
        READ.set(None);
    } else {
        let listed = LISTED.with_borrow(|listed| {
            let (at, version, value) = listed.as_ref()?;
            (*at == key && *version == generation).then(|| value.clone())
        });
        if let Some(listed) = listed {
            return listed;
        }
    }
    // 大项目里搜索可能超过普通调用的 5 秒，任务期间放宽到 60 秒。
    let _task = host::begin_task(
        &tr!("MyBatisX: 查找 Mapper", "MyBatisX: Looking for mappers"),
        false,
    );
    let xmls = Rc::new(mapper_xmls(&project));
    XMLS.set(Some((root.clone(), xmls.clone())));
    let (mappers, cut) = list(&project, &xmls);
    let sources: Vec<_> = crate::config::sources::data_source_choices(&project)
        .into_iter()
        .map(|choice| choice.source)
        .collect();
    let value = snapshot(&root, generation, &mappers, cut, &sources);
    LISTED.set(Some((key, generation, value.clone())));
    value
}

fn snapshot(
    root: &str,
    generation: u64,
    mappers: &[Value],
    cut: bool,
    sources: &[openidea_plugin::ConnectedDataSource],
) -> Value {
    json!({
        "root": root,
        "generation": generation,
        "list": mappers,
        "cut": cut,
        "connectedSources": sources,
        "defaultDialect": sources.first().map_or("mysql", |source| dialect_of(&source.driver)),
    })
}

/// 像 Mapper 的 Java 文件，按路径排。`sure` 的直接列出来；别的（`XxxDao`、dao 包下的）要读过才知道。
fn list(project: &Project, xmls: &MapperXmls) -> (Vec<Value>, bool) {
    let named: HashMap<String, &str> = xmls
        .by_namespace
        .keys()
        .map(|namespace| {
            (
                format!("{}.java", namespace.replace('.', "/")),
                &**namespace,
            )
        })
        .collect();
    let mut files = project
        .find_files("**/*.java", MAX_JAVA_FILES as u32)
        .unwrap_or_default();
    let cut = files.len() >= MAX_JAVA_FILES || xmls.incomplete;
    files.sort();
    let mappers = files
        .into_iter()
        .filter_map(|path| {
            let plain = path.replace('\\', "/");
            let (dir, file) = plain.rsplit_once('/').unwrap_or(("", &plain));
            let name = file.strip_suffix(".java").unwrap_or(file);
            // 从最长的一段比起：没有包名的 namespace 会和很多文件对得上。
            let namespace = plain
                .match_indices('/')
                .find_map(|(at, _)| named.get(&plain[at + 1..]).copied());
            let sure = namespace.is_some() || name.ends_with("Mapper");
            let likely = ["Dao", "DAO"].iter().any(|s| name.ends_with(s))
                || dir
                    .split('/')
                    .any(|part| matches!(part, "mapper" | "mappers" | "dao"));
            if !sure && !likely {
                return None;
            }
            let fqn = namespace.map_or_else(|| name_from(&plain), str::to_owned);
            let xml = namespace.and_then(|namespace| xmls.by_namespace[namespace].first());
            Some(json!({"path": path, "fqn": fqn, "sure": sure, "xml": xml}))
        })
        .collect();
    (mappers, cut)
}

/// 从路径看出全名；读过文件以后换成里面写的。
fn name_from(path: &str) -> String {
    let file = path.strip_suffix(".java").unwrap_or(path);
    let inside = ["/src/main/java/", "/src/test/java/", "/src/"]
        .iter()
        .find_map(|dir| file.split_once(dir))
        .map(|(_, rest)| rest);
    inside
        .unwrap_or_else(|| file.rsplit('/').next().unwrap_or(file))
        .replace('/', ".")
}

fn project_of(ctx: &Invocation) -> Result<Project, Error> {
    ctx.project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))
}

fn paths_of(params: &Value) -> impl Iterator<Item = &str> {
    params["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// 出名单时找到的 XML；插件重启过就再搜一次。
fn known_xmls(project: &Project) -> Rc<MapperXmls> {
    let root = project.root().unwrap_or_default();
    let known = XMLS.with_borrow(|xmls| {
        let (at, xmls) = xmls.as_ref()?;
        (*at == root).then(|| xmls.clone())
    });
    known.unwrap_or_else(|| {
        let _task = host::begin_task(
            &tr!("MyBatisX: 查找 Mapper", "MyBatisX: Looking for mappers"),
            false,
        );
        let xmls = Rc::new(mapper_xmls(project));
        XMLS.set(Some((root, xmls.clone())));
        xmls
    })
}

/// 对 `paths` 逐个执行，到时间就停，至少做一个。结果比请求的少时，页面接着要剩下的。
fn in_batch<'a>(
    paths: impl Iterator<Item = &'a str>,
    mut each: impl FnMut(&str) -> Value,
) -> Vec<Value> {
    let started = Instant::now();
    let mut out = Vec::new();
    for path in paths {
        out.push(each(path));
        if started.elapsed() >= BATCH {
            break;
        }
    }
    out
}

/// 读一批 Mapper 的摘要。不是 Mapper 或已经删掉的是 `null`。
pub fn read(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = project_of(ctx)?;
    let xmls = known_xmls(&project);
    let generation = project.generation().unwrap_or(0);
    let key = key_of(&project.root().unwrap_or_default());
    // 取出来用，读完放回去：读文件时不能还借着它。
    let mut known = READ
        .take()
        .filter(|(at, version, _)| (at, version) == (&key, &generation))
        .map(|(.., known)| known)
        .unwrap_or_default();
    let items = in_batch(paths_of(params), |path| {
        if let Some(summary) = known.get(path) {
            return summary.clone();
        }
        let summary =
            load(&project, path, &xmls).map_or(Value::Null, |mapper| summary(&project, &mapper));
        known.insert(path.to_owned(), summary.clone());
        summary
    });
    READ.set(Some((key, generation, known)));
    Ok(json!({"items": items}))
}

/// 一批 Mapper 的检查结果，每个 Mapper 一组。
pub fn issues(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = project_of(ctx)?;
    let xmls = known_xmls(&project);
    let items = in_batch(paths_of(params), |path| {
        load(&project, path, &xmls)
            .map(|mapper| check(&project, &mapper))
            .unwrap_or_default()
            .into()
    });
    Ok(json!({"items": items}))
}

/// 一个 Mapper 的方法和语句，带参数、类型和位置。
pub fn detail(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = project_of(ctx)?;
    let path = params["path"].as_str().unwrap_or("");
    let mapper = load(&project, path, &known_xmls(&project))
        .ok_or_else(|| Error::Invalid(tr!("读不到这个 Mapper", "This mapper could not be read")))?;
    Ok(json!({
        "methods": methods_json(&mapper),
        "statements": linked_xml(&mapper).map(|xml| statements_json(&mapper, xml)).unwrap_or_default(),
    }))
}

fn load(project: &Project, path: &str, xmls: &MapperXmls) -> Option<MapperFile> {
    load_mapper(project, path, xmls).filter(uses_mybatis)
}

fn summary(project: &Project, mapper: &MapperFile) -> Value {
    let java = &mapper.java;
    let xml = linked_xml(mapper);
    let plus = java.base_mapper_entity.is_some() || mapper.java_text.contains("com.baomidou");
    let methods: Vec<_> = java.methods.iter().map(|m| m.name.as_str()).collect();
    let statements: Vec<_> = xml
        .into_iter()
        .flat_map(|xml| &xml.statements)
        .map(|s| json!([s.attr_value("id").unwrap_or(""), s.tag]))
        .collect();
    json!({
        "fqn": java.fqn,
        "framework": if plus { "mybatis-plus" } else { "mybatis" },
        "entityType": java.base_mapper_entity,
        "entityPackage": mapper_entity_package(java),
        "range": range_json(&mapper.java_text, java.name_start, java.name_end),
        "methods": methods,
        "xml": xml.and(mapper.xml_path.as_ref()),
        "statements": statements,
        "issues": check(project, mapper).len(),
    })
}

fn methods_json(mapper: &MapperFile) -> Vec<Value> {
    mapper
        .java
        .methods
        .iter()
        .map(|method| {
            let params: Vec<Value> = method
                .params
                .iter()
                .map(|param| {
                    json!({
                        "name": param.name.as_str(),
                        "javaType": param.ty.as_str(),
                        "paramAnnotation": param.annotation("Param").and_then(|a| a.value()),
                    })
                })
                .collect();
            json!({
                "name": method.name.as_str(),
                "returnType": method.return_type.as_str(),
                "range": range_json(&mapper.java_text, method.name_start, method.name_end),
                "params": params,
            })
        })
        .collect()
}

fn statements_json(mapper: &MapperFile, xml: &MapperXml) -> Vec<Value> {
    xml
        .statements
        .iter()
        .map(|statement| {
            let id = statement.attr_value("id").unwrap_or("");
            json!({
                "id": id,
                "kind": statement.tag.as_str(),
                "range": statement
                    .attr("id")
                    .map(|attr| range_json(&mapper.xml_text, attr.value_start, attr.value_end))
                    .unwrap_or_else(|| range_json(&mapper.xml_text, statement.start, statement.start)),
                "resultType": statement.attr_value("resultType"),
                "resultMap": statement.attr_value("resultMap"),
            })
        })
        .collect()
}

/// 静态检查。编辑器里也有同样的提示，这里是给面板汇总用的。
fn check(project: &Project, mapper: &MapperFile) -> Vec<Value> {
    let mut issues = Vec::new();
    let linked = linked_xml(mapper);
    match linked {
        None if mapper.xml.is_some() => {
            issues.push(issue_json(
                &mapper.java_path,
                &mapper.java_text,
                mapper.java.name_start,
                mapper.java.name_end,
                "warning",
                "MB101",
                &tr!(
                    "找到同名 XML，但 namespace 与 Mapper 全限定名不匹配",
                    "The XML of the same name has another namespace"
                ),
            ));
        }
        None => {
            for method in crate::project::mappers::methods_to_write(project, &mapper.java) {
                issues.push(issue_json(
                    &mapper.java_path,
                    &mapper.java_text,
                    method.name_start,
                    method.name_end,
                    "warning",
                    "MB102",
                    &tr!(
                        "缺少 SQL：没有注解 SQL，也没有匹配 namespace 的 XML",
                        "No SQL: no annotation and no XML with this namespace"
                    ),
                ));
            }
        }
        Some(xml) => {
            for method in crate::project::mappers::methods_to_write(project, &mapper.java) {
                if !mapper.has_statement(&method.name) {
                    issues.push(issue_json(
                        &mapper.java_path,
                        &mapper.java_text,
                        method.name_start,
                        method.name_end,
                        "warning",
                        "MB103",
                        &tr!(
                            "Mapper XML 缺少对应语句",
                            "No statement for this method in the mapper XML"
                        ),
                    ));
                }
            }
            if let Some(path) = mapper.xml_path.as_deref() {
                let methods = crate::project::mappers::MapperMethods::of(
                    project,
                    crate::project::java_files::JavaFile {
                        path: mapper.java_path.clone(),
                        text: mapper.java_text.clone(),
                        java: mapper.java.clone(),
                    },
                );
                let orphans = crate::features::inspections::orphan_statements(
                    project,
                    &methods,
                    xml,
                    &mapper.java.fqn,
                );
                for id in orphans.iter().filter_map(|statement| statement.attr("id")) {
                    issues.push(issue_json(
                        path,
                        &mapper.xml_text,
                        id.value_start,
                        id.value_end,
                        "warning",
                        "MB104",
                        &tr!(
                            "XML 语句没有对应的 Mapper 方法",
                            "No mapper method for this statement"
                        ),
                    ));
                }
                // MB105/MB106：`${}` 注入风险与缺少 WHERE 的写语句。
                for statement in &xml.statements {
                    let body = node_body(&mapper.xml_text, statement);
                    // 正文从开始标签之后算起，偏移要加在正文起点上。
                    let body_at = opening_tag_end(&mapper.xml_text, statement.start)
                        .unwrap_or(statement.start);
                    for r in crate::syntax::xml::param_refs(body) {
                        if crate::features::inspections::is_raw_text(&r) {
                            issues.push(issue_json(
                                path,
                                &mapper.xml_text,
                                body_at + r.start,
                                body_at + r.end,
                                "warning",
                                "MB105",
                                &tr!(
                                    "不建议使用 ${{}} 文本拼接，存在 SQL 注入风险",
                                    "${{}} pastes text into the SQL and allows SQL injection"
                                ),
                            ));
                        }
                    }
                    if crate::features::inspections::writes_whole_table(
                        &mapper.xml_text,
                        xml,
                        statement,
                    ) && let Some(attr) = statement.attr("id")
                    {
                        issues.push(issue_json(
                            path,
                            &mapper.xml_text,
                            attr.value_start,
                            attr.value_end,
                            "warning",
                            "MB106",
                            &tr!(
                                "写语句没有 WHERE 条件，会作用到整张表",
                                "No WHERE: this writes the whole table"
                            ),
                        ));
                    }
                }
            }
        }
    }
    issues
}

/// 名字不是 `XxxMapper` 的，要有 XML、注解或实体才算：`XxxDao` 也可能是 JDBC、Hibernate 的接口，
/// 列进来会把它的每个方法都报成缺少 SQL。
fn uses_mybatis(mapper: &MapperFile) -> bool {
    let java = &mapper.java;
    java.name.ends_with("Mapper")
        || mapper.xml.is_some()
        || java.base_mapper_entity.is_some()
        || java.annotations.iter().any(|a| a.name == "Mapper")
        || java.methods.iter().any(|m| m.has_annotation_sql())
}

fn linked_xml(mapper: &MapperFile) -> Option<&MapperXml> {
    mapper
        .xml
        .as_ref()
        .filter(|xml| xml.namespace.as_deref() == Some(&mapper.java.fqn))
}

fn range_json(text: &str, start: usize, end: usize) -> Value {
    let range = crate::syntax::text::range(text, start, end);
    json!({
        "start": {"line": range.start.line, "character": range.start.character},
        "end": {"line": range.end.line, "character": range.end.character},
    })
}

fn issue_json(
    path: &str,
    text: &str,
    start: usize,
    end: usize,
    severity: &str,
    code: &str,
    message: &str,
) -> Value {
    let range = range_json(text, start, end);
    json!({
        "path": path,
        "line": range["start"]["line"],
        "range": range,
        "severity": severity,
        "code": code,
        "message": message,
    })
}

fn dialect_of(driver: &str) -> &'static str {
    let driver = driver.to_ascii_lowercase();
    if driver.contains("oracle") {
        "oracle"
    } else if driver.contains("postgres") {
        "postgresql"
    } else if driver.contains("sqlserver") || driver.contains("mssql") {
        "sqlserver"
    } else {
        "mysql"
    }
}

/// 名单、内容、详情和检查结果合在一起，只给测试核对用。
#[cfg(test)]
pub fn full_snapshot(ctx: &Invocation) -> Value {
    let mut whole = build_snapshot(ctx, true);
    let list = whole["list"].take();
    let (mut mappers, mut xmls, mut issues) = (vec![], Vec::<Value>::new(), vec![]);
    for path in list.as_array().unwrap().iter().map(|item| &item["path"]) {
        let ask = json!({"paths": [path], "path": path});
        let mut mapper = read(&ask, ctx).unwrap()["items"][0].take();
        if mapper.is_null() {
            continue;
        }
        let mut detail = detail(&ask, ctx).unwrap();
        let fqn = mapper["fqn"].as_str().unwrap();
        mapper["simpleName"] = fqn.rsplit('.').next().unwrap().into();
        mapper["path"] = path.clone();
        let xml = mapper["xml"].clone();
        if !xml.is_null() && xmls.iter().all(|x| x["path"] != xml) {
            xmls.push(json!({"path": xml, "namespace": mapper["fqn"], "statements": detail["statements"].take()}));
        }
        let found = self::issues(&ask, ctx).unwrap()["items"][0].take();
        assert_eq!(found.as_array().unwrap().len(), mapper["issues"]);
        issues.extend(found.as_array().unwrap().iter().cloned());
        mappers.push(mapper);
    }
    whole["mappers"] = mappers.into();
    whole["xmlMappers"] = xmls.into();
    whole["issues"] = issues.into();
    whole
}
