//! 给已有的 Mapper 方法写语句：XML 里的标签、返回类型和 `@Param`。
use crate::codegen::bundle::resource_dir;
use crate::codegen::method_name::insert::{
    PARAM, Target, add_imports, is_taken, looks_generable, target,
};
use crate::codegen::method_name::mapping::{Column, Mapping};
use crate::codegen::settings::GenSettings;
use crate::project::java_files::{JavaFile, find_java_from};
use crate::project::mappers::MapperMethods;
use crate::project::xml_files::{find_xml, find_xmls};
use crate::syntax::java::{JavaType, Method, parse_java};
use crate::syntax::xml::{RefKind, parse_mapper};
use openidea_plugin::{Error, Invocation, Project, TextEdit, host};
use std::collections::BTreeSet;

/// 生成 Mapper XML；已存在时返回已有路径。同名 XML 用不了时报错，不覆盖用户写的内容。
pub fn ensure_mapper_xml(
    project: &Project,
    java_path: &str,
    java: &JavaType,
) -> Result<String, Error> {
    if let (Some(path), Some(_)) = find_xml(project, java) {
        return Ok(path);
    }
    let path = new_xml_path(project, java_path, java, &GenSettings::load().mapper_dir);
    ensure_no_unusable_xml(project, java, &path)?;
    let mapping = crate::codegen::method_name::mapping::mapping_for(project, java, None);
    let text = project.read_file(java_path).unwrap_or_default();
    let body = mapper_xml_body(project, java, &text, mapping);
    project.write_file(&path, &body)?;
    Ok(path)
}

/// 没找到接口的 XML，不等于没有：可能有语法错误，或 namespace 对不上。这时不能生成新的。
pub fn ensure_no_unusable_xml(project: &Project, java: &JavaType, path: &str) -> Result<(), Error> {
    let mut candidates = crate::project::xml_files::xml_candidates(project, java);
    candidates.push(path.to_owned());
    for candidate in candidates {
        // 编译输出里的副本不算。
        if ["/target/", "/build/"]
            .iter()
            .any(|d| candidate.contains(d))
        {
            continue;
        }
        let text = match project.read_file(&candidate) {
            Ok(text) if text.trim().is_empty() => continue,
            Ok(text) => text,
            // 有这个文件但读不了，也不能覆盖。
            Err(error) if project.exists(&candidate)? => return Err(error),
            Err(_) => continue,
        };
        match parse_mapper(&text) {
            Some(xml) if candidate == path => {
                return Err(Error::Invalid(tr!(
                    "{candidate} 已存在，但 namespace 是「{}」，接口是「{}」。请先改成一致；没有修改任何文件",
                    "{candidate} already exists, but its namespace is \"{}\" and the interface is \"{}\". Make them match first. No file was changed",
                    xml.namespace.unwrap_or_default(),
                    java.fqn
                )));
            }
            None if candidate == path || text.contains(java.fqn.as_str()) => {
                return Err(Error::Invalid(tr!(
                    "{candidate} 已存在，但有 XML 语法错误（例如没有转义的 < 或 &）。请先修好；没有修改任何文件",
                    "{candidate} already exists, but it is not valid XML (an unescaped < or &, for example). Fix it first. No file was changed"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 新 XML 放哪：同包其他 Mapper 的 XML 在哪就放哪（接口和 XML 可能分在两个模块），
/// 没有先例时放接口所在模块的 `mapper_dir`。
pub fn new_xml_path(
    project: &Project,
    java_path: &str,
    java: &JavaType,
    mapper_dir: &str,
) -> String {
    let query = openidea_plugin::TextQuery {
        pattern: format!("namespace=\"{}.", java.package),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.xml".into()],
        exclude: vec![],
    };
    let sibling = project
        .search_text(&query, 50)
        .ok()
        .into_iter()
        .flat_map(|found| found.matches)
        .map(|m| m.location.path)
        .find(|path| !path.contains("/target/") && !path.contains("/build/"));
    let dir = if let Some((dir, _)) = sibling.as_deref().and_then(|p| p.rsplit_once('/')) {
        dir.to_owned()
    } else if let Some((module, _)) = java_path.split_once("src/main/java/") {
        format!("{module}{}", resource_dir(mapper_dir))
    } else {
        java_path.rsplit_once('/').map_or("", |(d, _)| d).to_owned()
    };
    format!("{dir}/{}.xml", java.name)
}

pub fn mapper_xml_body(
    project: &Project,
    java: &JavaType,
    java_text: &str,
    mapping: Option<Mapping>,
) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\" \"https://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n");
    out.push_str(&format!("<mapper namespace=\"{}\">\n", java.fqn));
    let mapping = mapping.map(|mut mapping| {
        let key = mapping.key.clone().unwrap_or_else(|| "id".into());
        out.push_str(&result_map_block(&mapping, &[key]));
        mapping.result_map = Some("BaseResultMap".into());
        mapping
    });
    let mut written = BTreeSet::new();
    for method in crate::project::mappers::methods_to_write(project, java) {
        // 重载的方法共用一条语句，id 重复 MyBatis 启动不了。
        if !written.insert(method.name.as_str()) {
            continue;
        }
        out.push('\n');
        out.push_str(&statement_snippet(
            project,
            java,
            java_text,
            method,
            mapping.as_ref(),
        ));
        out.push('\n');
    }
    out.push_str("</mapper>\n");
    out
}

pub fn result_map_block(mapping: &Mapping, keys: &[String]) -> String {
    let mut out = format!(
        "\n    <resultMap id=\"BaseResultMap\" type=\"{}\">\n",
        mapping.entity_fqn
    );
    let is_key = |c: &&Column| keys.contains(&c.property);
    // DTD 要求 `<id>` 都在 `<result>` 前面，顺序不对 MyBatis 启动时就报错。
    let ids = mapping.columns.iter().filter(is_key);
    let results = mapping.columns.iter().filter(|c| !is_key(c));
    for (tag, c) in ids.map(|c| ("id", c)).chain(results.map(|c| ("result", c))) {
        let handler = c
            .type_handler
            .as_ref()
            .map(|handler| format!(" typeHandler=\"{handler}\""))
            .unwrap_or_default();
        out.push_str(&format!(
            "        <{tag} column=\"{}\" property=\"{}\"{handler}/>\n",
            xml_text(&c.column),
            c.property
        ));
    }
    out.push_str("    </resultMap>\n");
    out
}

pub fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// 按方法名开头判断语句类型；认不出的当查询。
pub fn statement_tag(name: &str) -> &'static str {
    const VERBS: &[(&str, &[&str])] = &[
        (
            "insert",
            &["insert", "add", "save", "create", "new", "batchInsert"],
        ),
        (
            "update",
            &[
                "update",
                "modify",
                "set",
                "edit",
                "change",
                "batchUpdate",
                "upsert",
            ],
        ),
        (
            "delete",
            &["delete", "del", "remove", "cancel", "clear", "batchDelete"],
        ),
    ];
    VERBS
        .iter()
        .find(|(_, verbs)| {
            verbs.iter().any(|verb| {
                name.strip_prefix(verb)
                    .is_some_and(|rest| !rest.starts_with(|c: char| c.is_lowercase()))
            })
        })
        .map_or("select", |(tag, _)| tag)
}

/// 一行结果的类型：`List<Order>`、`IPage<Order>` 取元素，`@MapKey` 的 Map 取值。
pub fn row_type(method: &Method) -> &str {
    let mut ty = method.return_type.trim();
    if method.annotation("MapKey").is_some()
        && let Some((_, args)) = ty.split_once('<')
        && let Some((_, value)) = args.split_once(',')
    {
        ty = value.trim_end().strip_suffix('>').unwrap_or(value).trim();
    }
    while let Some((outer, inner)) = ty.split_once('<') {
        let outer = outer.trim().rsplit('.').next().unwrap_or("");
        if matches!(
            outer,
            "List" | "Collection" | "Set" | "Optional" | "IPage" | "Page" | "Cursor"
        ) {
            ty = inner.trim_end().strip_suffix('>').unwrap_or(inner).trim();
        } else {
            ty = outer;
        }
    }
    // `byte[]` 是一个值，不是一组。
    if ty == "byte[]" {
        return ty;
    }
    ty.trim_end_matches("[]")
}

/// `<select>` 的结果属性，写全限定名。
pub fn result_attr(
    project: &Project,
    java: &JavaType,
    ty: &str,
    mapping: Option<&Mapping>,
) -> String {
    if ty.is_empty() || ty == "void" {
        return String::new();
    }
    if let Some(mapping) = mapping
        && ty.rsplit('.').next() == Some(mapping.entity.as_str())
    {
        return match &mapping.result_map {
            Some(id) => format!(" resultMap=\"{id}\""),
            None => format!(" resultType=\"{}\"", mapping.entity_fqn),
        };
    }
    // MyBatis 自带这些别名。
    let alias = match ty {
        "int" | "Integer" => "int",
        "long" | "Long" => "long",
        "boolean" | "Boolean" => "boolean",
        "double" | "Double" => "double",
        "float" | "Float" => "float",
        "short" | "Short" => "short",
        "byte" | "Byte" => "byte",
        "byte[]" => "_byte[]",
        "String" => "string",
        "BigDecimal" => "bigdecimal",
        "Date" => "date",
        "Object" => "object",
        "Map" | "HashMap" => "map",
        _ => "",
    };
    if !alias.is_empty() {
        return format!(" resultType=\"{alias}\"");
    }
    let suffix = format!(".{ty}");
    let fqn = if ty.contains('.') {
        ty.to_owned()
    } else if let Some(import) = java.imports.iter().find(|i| i.ends_with(&suffix)) {
        import.clone()
    } else {
        // 同包或通配 import 的类，要到项目里找才知道是哪个包。
        find_java_from(project, ty, Some(java))
            .map(|(_, found)| found.fqn)
            .unwrap_or_else(|| format!("{}{suffix}", java.package))
    };
    format!(" resultType=\"{fqn}\"")
}

/// 生成单条语句：方法名能推导 SQL 时写全，否则给出标签和待补的正文。
pub fn statement_snippet(
    project: &Project,
    java: &JavaType,
    java_text: &str,
    method: &Method,
    mapping: Option<&Mapping>,
) -> String {
    let generated = mapping.and_then(|m| {
        crate::codegen::method_name::sql::generate_for(project, java_text, java, method, m).ok()
    });
    if let Some(generated) = generated {
        return generated.xml;
    }
    let tag = statement_tag(&method.name);
    let result = if tag == "select" {
        result_attr(project, java, row_type(method), mapping)
    } else {
        String::new()
    };
    let todo = tr!("补充 SQL", "write the SQL");
    format!(
        "    <{tag} id=\"{}\"{result}>\n        <!-- TODO: {todo} -->\n    </{tag}>",
        method.name
    )
}

/// 为 Mapper 方法生成 XML 语句，返回 XML 路径与插入编辑（可撤销）；语句已存在时没有编辑。
/// XML 不存在时先按约定位置创建，此时语句已经写在里面。
pub fn generate_statement_edits(
    project: &Project,
    java_path: &str,
    java: &JavaType,
    method: &Method,
) -> Result<(String, Vec<TextEdit>), Error> {
    let path = ensure_mapper_xml(project, java_path, java)?;
    let text = project.read_file(&path)?;
    if parse_mapper(&text).is_some_and(|xml| xml.statement(&method.name).is_some()) {
        return Ok((path, Vec::new()));
    }
    let mapping = crate::codegen::method_name::mapping::mapping_for(project, java, Some(&text));
    let java_text = project.read_file(java_path).unwrap_or_default();
    let snippet = statement_snippet(project, java, &java_text, method, mapping.as_ref());
    let edit = crate::codegen::method_name::insert::append_statement(&text, &path, &snippet)?;
    Ok((path, vec![edit]))
}

/// 修改已有文件：打开着就改编辑器里的内容，可以撤销；没打开才写文件，宿主不能改没打开的文档。
pub fn change_file(project: &Project, path: &str, edits: &[TextEdit]) -> Result<(), Error> {
    // 改开着的文件时，宿主只收项目内的相对路径；搜索和文件列表给的是绝对路径。
    let relative = crate::project::paths::relative_path(path, &project.root()?);
    match project.document(&relative) {
        Ok(document) => project
            .apply_document_edits(&relative, document.version, edits)
            .map(drop),
        Err(Error::NotFound(_)) => {
            let text = project.read_file(path)?;
            project.write_file(path, &apply_edits(&text, edits))
        }
        Err(error) => Err(error),
    }
}

pub fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
    let mut spans: Vec<_> = edits
        .iter()
        .filter_map(|edit| {
            let start = crate::syntax::text::byte_at(text, edit.range.start)?;
            let end = crate::syntax::text::byte_at(text, edit.range.end)?;
            Some((start, end, edit.text.as_str()))
        })
        .collect();
    spans.sort_by_key(|(start, ..)| std::cmp::Reverse(*start));
    let mut out = text.to_owned();
    for (start, end, new) in spans {
        out.replace_range(start..end, new);
    }
    out
}

/// 给方法参数补 `@Param` 和它的 import；都有时没有编辑。
pub fn param_edits(doc_text: &str, java: &JavaType, method: &Method) -> Vec<TextEdit> {
    // Spring Data 也有一个 `@Param`，已经 import 了它就只能写全限定名。
    let taken = is_taken(java, PARAM);
    let annotation = if taken { PARAM } else { "Param" };
    let has_param = |p: &crate::syntax::java::Param| {
        p.has_annotation(annotation) || p.has_annotation("Param") || p.has_annotation(PARAM)
    };
    let mut edits: Vec<_> = method
        .params
        .iter()
        .filter(|p| !has_param(p) && !p.is_special())
        .map(|param| {
            let blank = doc_text[param.start..].len() - doc_text[param.start..].trim_start().len();
            let at = param.start + blank;
            TextEdit {
                range: crate::syntax::text::range(doc_text, at, at),
                text: format!("@{annotation}(\"{}\") ", param.name),
            }
        })
        .collect();
    if !edits.is_empty() && !taken {
        edits.extend(add_imports(doc_text, java, &[PARAM]));
    }
    edits
}

/// 从上下文取 Mapper 并补齐 XML。
pub fn generate_statement_command(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx.editor().ok_or_else(|| {
        Error::Invalid(tr!("请先打开 Mapper 接口", "Open a mapper interface first"))
    })?;
    let doc = editor.document()?;
    let java = parse_java(&doc.text).ok_or_else(|| {
        Error::Invalid(tr!(
            "当前文件不是 Java 类型",
            "This file is not a Java type"
        ))
    })?;
    if !java.is_mapper() {
        return Err(Error::Invalid(tr!(
            "当前文件不是 Mapper 接口",
            "This file is not a mapper interface"
        )));
    }
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let selections = editor.selections()?;
    let byte = selections
        .first()
        .and_then(|r| crate::syntax::text::byte_at(&doc.text, r.start))
        .unwrap_or(0);
    // 没写成声明的名字会被并进下一个方法。
    if let Some(Target::Bare(start, end)) = target(&doc.text, &java, byte)
        && looks_generable(&doc.text[start..end])
    {
        return Err(Error::Invalid(tr!(
            "{} 还没有写成方法，请用 Alt+Enter 里的「按方法名生成 SQL」",
            "{} is not a method yet. Use Alt+Enter, Generate SQL from the method name",
            &doc.text[start..end]
        )));
    }
    let mapper = JavaFile {
        path: editor.path(),
        text: doc.text,
        java,
    };
    let java = &mapper.java;
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end)
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "光标不在 Mapper 方法内",
                "The caret is not in a mapper method"
            ))
        })?;
    // 同一个 namespace 的任何一个 XML 里有，就不能再写一条，否则 MyBatis 启动不了。
    let files = find_xmls(&project, &java.fqn);
    if let Some((file, node)) = files.with_id(RefKind::Statement, &method.name).next() {
        let line = crate::syntax::text::line_of(&file.text, node.start);
        host::open_location(&file.path, line, 0)?;
        return Ok(tr!(
            "语句已在 XML 中：{}",
            "The statement is already in the XML: {}",
            method.name
        ));
    }
    if let Some(reason) = needs_no_statement(&project, &mapper, method) {
        return Err(Error::Invalid(reason));
    }
    let (xml_path, edits) = generate_statement_edits(&project, &mapper.path, java, method)?;
    // 新建的 XML 里已经有这条语句，没有编辑。
    if !edits.is_empty() {
        change_file(&project, &xml_path, &edits)?;
    }
    let text = project.read_file(&xml_path)?;
    let line = parse_mapper(&text)
        .and_then(|xml| xml.statement(&method.name).map(|s| s.start))
        .map_or(0, |at| crate::syntax::text::line_of(&text, at));
    host::open_location(&xml_path, line, 0)?;
    Ok(tr!(
        "已生成语句：{}",
        "Generated the statement {}",
        method.name
    ))
}

/// 不需要 XML 语句的方法，说明为什么。写了的话 MyBatis 启动不了，或者会替换掉 MyBatis-Plus 的实现。
pub fn needs_no_statement(project: &Project, mapper: &JavaFile, method: &Method) -> Option<String> {
    let name = &method.name;
    if method.has_annotation_sql() {
        return Some(tr!(
            "{name} 的 SQL 已经写在注解里，不需要 XML 语句",
            "The SQL of {name} is in its annotation, so it needs no XML statement"
        ));
    }
    if !method.is_abstract() {
        return Some(tr!(
            "{name} 有自己的方法体，不需要 XML 语句",
            "{name} has a body, so it needs no XML statement"
        ));
    }
    MapperMethods::of(project, mapper.clone())
        .is_built_in(name)
        .then(|| {
            tr!(
                "{name} 由 MyBatis-Plus 提供，写进 XML 会替换掉它",
                "MyBatis-Plus provides {name}, and a statement in the XML would replace it"
            )
        })
}

pub fn generate_param_command(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx.editor().ok_or_else(|| {
        Error::Invalid(tr!("请先打开 Mapper 接口", "Open a mapper interface first"))
    })?;
    let doc = editor.document()?;
    let java = parse_java(&doc.text).ok_or_else(|| {
        Error::Invalid(tr!(
            "当前文件不是 Java 类型",
            "This file is not a Java type"
        ))
    })?;
    let selections = editor.selections()?;
    let byte = selections
        .first()
        .and_then(|r| crate::syntax::text::byte_at(&doc.text, r.start))
        .unwrap_or(0);
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end)
        .ok_or_else(|| Error::Invalid(tr!("光标不在方法内", "The caret is not in a method")))?;
    let edits = param_edits(&doc.text, &java, method);
    if edits.is_empty() {
        return Ok(tr!(
            "所有参数都已有 @Param",
            "Every parameter already has @Param"
        ));
    }
    editor.apply_edits(doc.version, &edits)?;
    Ok(tr!("已生成 @Param", "Generated @Param"))
}

#[cfg(test)]
#[path = "statement_tests.rs"]
mod tests;
