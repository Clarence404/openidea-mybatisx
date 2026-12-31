//! 在编辑器里用：补全方法名，写入声明、注解或 XML，补上 import。
use crate::codegen::method_name::grammar::{State, next, suggestions};
use crate::codegen::method_name::mapping::{Column, Mapping, mapping_for};
use crate::codegen::method_name::sql::{Generated, Refusal, generate, generate_for};
use crate::project::java_files::find_java_from;
use crate::project::mappers::extends_plus;
use crate::syntax::java::{JavaType, Method, parse_java};
use crate::syntax::text::{line_bounds, mask_java, range};
use crate::syntax::xml::parse_mapper;
use openidea_plugin::providers::{CompletionItem, CompletionKind, Document};
use openidea_plugin::{Error, NotificationLevel, Project, TextEdit, host};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// 光标所在的、还没写成声明的方法名：独占成员位置，后面不是括号。
pub fn bare_name(text: &str, byte: usize) -> Option<(usize, usize)> {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let byte = byte.min(text.len());
    let start = text[..byte].rfind(|c| !ident(c)).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[byte..]
        .find(|c| !ident(c))
        .map_or(text.len(), |i| byte + i);
    let (line_start, _) = line_bounds(text, start);
    let masked = mask_java(text);
    // 注释与字符串在 mask 后是空白。
    if start == end || masked.get(start..end) != text.get(start..end) {
        return None;
    }
    let open = masked[..start].matches('{').count();
    let close = masked[..start].matches('}').count();
    if open != close + 1 || !text[line_start..start].trim().is_empty() {
        return None;
    }
    Some((start, end))
}

thread_local! {
    /// 输入时每个字符都会问一次补全，映射信息短暂缓存以守住 50 ms。
    static RECENT: RefCell<Option<(String, Instant, Mapping)>> = const { RefCell::new(None) };
}

pub fn completion_mapping(doc: &Document, java: &JavaType) -> Option<Mapping> {
    let cached = RECENT.with(|r| {
        r.borrow()
            .as_ref()
            .filter(|(path, at, _)| *path == doc.path && at.elapsed() < Duration::from_secs(5))
            .map(|(_, _, mapping)| mapping.clone())
    });
    if cached.is_some() {
        return cached;
    }
    let project = host::project_of(&doc.path)?;
    let xml = if extends_plus(&project, java) {
        None
    } else {
        crate::project::xml_files::find_xml_text(&project, java).map(|(_, text)| text)
    };
    let mapping = mapping_for(&project, java, xml.as_deref())?;
    RECENT.with(|r| *r.borrow_mut() = Some((doc.path.clone(), Instant::now(), mapping.clone())));
    Some(mapping)
}

pub fn completion(doc: &Document, java: &JavaType, byte: usize) -> Vec<CompletionItem> {
    let Some((start, end)) = bare_name(&doc.text, byte) else {
        return Vec::new();
    };
    let typed = &doc.text[start..byte.max(start)];
    let Some(mapping) = completion_mapping(doc, java) else {
        return Vec::new();
    };
    suggestions(typed, &mapping.columns)
        .into_iter()
        .take(200)
        .enumerate()
        .map(|(i, name)| {
            let mut item = CompletionItem::new(&name, CompletionKind::Method);
            item.detail = Some(format!("{} · {}", mapping.table, mapping.entity));
            item.replace = Some(range(&doc.text, start, end));
            item.sort_text = Some(format!("0{i:04}"));
            item
        })
        .collect()
}

/// 光标处能生成 SQL 的方法名：裸方法名，或已经写好声明但 XML 里还没有的方法。
pub fn target(text: &str, java: &JavaType, byte: usize) -> Option<Target> {
    if let Some(method) = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end && m.is_abstract())
    {
        // 没写分号的裸名字会被并进下一个方法，所以先排除光标其实停在裸名字上的情况。
        let on_bare = bare_name(text, byte).is_some_and(|(_, end)| end <= method.name_start);
        if !on_bare {
            return (!method.has_annotation_sql()).then_some(Target::Declared);
        }
    }
    bare_name(text, byte).map(|(start, end)| Target::Bare(start, end))
}

pub enum Target {
    Declared,
    Bare(usize, usize),
}

/// 粗略判断方法名是否以支持的动词开头，决定要不要显示操作；真正的解析在用户选中后进行。
pub fn looks_generable(name: &str) -> bool {
    next(State::Start, &[]).iter().any(|(verb, _, _)| {
        name.strip_prefix(verb.as_str()).is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_uppercase()) || (verb == "count" && rest.is_empty())
        })
    })
}

/// 生成方法声明（裸名字时）、import 与 XML 语句，两个文件一次改完、可一起撤销。
/// 没有 XML 时新建一个，其中已经带有声明过的方法的语句，这时没有别的编辑。
pub fn edits(
    project: &Project,
    path: &str,
    text: &str,
    name: &str,
) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
    // 裸名字没有分号，会和后面的方法连在一起；换成等长空白再解析，偏移不变。
    let java = parse_java(text).ok_or_else(|| {
        Error::Invalid(tr!(
            "无法解析 Mapper 接口",
            "The mapper interface could not be parsed"
        ))
    })?;
    let bare = find_bare(text, name);
    let java = match bare {
        Some((start, end)) => {
            let mut blank = text.to_owned();
            blank.replace_range(start..end, &" ".repeat(end - start));
            parse_java(&blank).unwrap_or(java)
        }
        None => java,
    };
    let method = java
        .methods
        .iter()
        .find(|m| bare.is_none() && m.name == name && m.is_abstract());
    let plan = |xml: Option<&str>| plan(project, text, &java, method, name, xml);
    let (xml_path, xml) = match crate::project::xml_files::find_xml_text(project, &java) {
        Some(found) => found,
        None => {
            // 先确认生成得出来，再新建文件。
            plan(None)?;
            let xml_path = crate::codegen::statement::ensure_mapper_xml(project, path, &java)?;
            let xml = project.read_file(&xml_path)?;
            if has_statement(&xml, name) {
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisX",
                    &tr!(
                        "已创建 {xml_path}，其中包含语句 {name}",
                        "Created {xml_path} with the statement {name}"
                    ),
                );
                return Ok(Vec::new());
            }
            (xml_path, xml)
        }
    };
    if has_statement(&xml, name) {
        return Err(Error::Invalid(tr!(
            "{xml_path} 里已经有 {name} 语句",
            "{xml_path} already has the statement {name}"
        )));
    }
    let (mapping, generated) = plan(Some(&xml))?;

    let mut out = Vec::new();
    if let Some((start, end)) = bare {
        let declaration = format!("{} {name}({});", generated.returns, generated.params);
        let (declaration, import) = import_edit(project, text, &java, &mapping, declaration);
        let mut java_edits = vec![TextEdit {
            range: range(text, start, end),
            text: declaration,
        }];
        java_edits.extend(import);
        out.push((path.to_owned(), java_edits));
    }
    let edit = append_statement(&xml, &xml_path, &generated.xml)?;
    out.push((xml_path, vec![edit]));
    Ok(out)
}

pub fn has_statement(xml: &str, name: &str) -> bool {
    parse_mapper(xml).is_some_and(|m| m.statement(name).is_some())
}

/// 要生成的语句，生成不了时说明原因。
pub fn plan(
    project: &Project,
    text: &str,
    java: &JavaType,
    method: Option<&Method>,
    name: &str,
    xml: Option<&str>,
) -> Result<(Mapping, Generated), Error> {
    let mapping = mapping_for(project, java, xml).ok_or_else(|| {
        Error::Invalid(tr!(
            "找不到实体类：请让 Mapper 继承 BaseMapper<实体>，或在 XML 里声明 resultMap",
            "No entity class was found. Extend BaseMapper<Entity> or declare a resultMap in the XML"
        ))
    })?;
    if mapping.table.is_empty() {
        return Err(Error::Invalid(tr!(
            "{} 的表名在注解里是常量，看不出是哪张表",
            "The table name of {} is a constant in its annotation, so the table is unknown",
            mapping.entity
        )));
    }
    let generated = match method {
        Some(method) => generate_for(project, text, java, method, &mapping),
        None => generate(name, &mapping).ok_or(Refusal::Name),
    };
    let generated = generated.map_err(|refusal| {
        Error::Invalid(match refusal {
            Refusal::Name => match mapping.skipped.iter().find(|p| needs(name, p, &mapping)) {
                Some(property) => tr!(
                    "无法从方法名 {name} 推导 SQL：{property} 不是列（标了 exist = false，或者 resultMap 里没有写）",
                    "No SQL can be derived from the method name {name}: {property} is not a column (it is marked exist = false, or the resultMap does not list it)"
                ),
                None => tr!(
                    "无法从方法名 {name} 推导 SQL：字段名要与 {} 的属性一致",
                    "No SQL can be derived from the method name {name}: field names must match the properties of {}",
                    mapping.entity
                ),
            },
            Refusal::Params(wanted) => tr!(
                "{name} 的参数和方法名对不上，按方法名需要的是：({wanted})。请改成一致，或手写 SQL",
                "The parameters of {name} do not match its name, which needs ({wanted}). Make them match, or write the SQL by hand"
            ),
            Refusal::Returns => tr!(
                "{name} 的返回类型 {} 装不下按方法名查出来的内容，请修改返回类型，或手写 SQL",
                "The return type {} of {name} cannot hold what its name selects. Change the return type, or write the SQL by hand",
                method.map_or("", |m| m.return_type.as_str())
            ),
        })
    })?;
    Ok((mapping, generated))
}

/// 名字推导不出 SQL，只是因为 `property` 不是列。
pub fn needs(name: &str, property: &str, mapping: &Mapping) -> bool {
    let mut mapping = mapping.clone();
    mapping.columns.push(Column {
        property: property.to_owned(),
        column: property.to_owned(),
        ..Column::default()
    });
    generate(name, &mapping).is_some()
}

/// 在 `</mapper>` 前加一条语句。
pub fn append_statement(xml: &str, path: &str, statement: &str) -> Result<TextEdit, Error> {
    let at = xml
        .rfind("</mapper>")
        .ok_or_else(|| Error::Invalid(tr!("{path} 里没有 </mapper>", "{path} has no </mapper>")))?;
    let at = xml[..at].trim_end().len();
    Ok(TextEdit {
        range: range(xml, at, at),
        text: with_eol(xml, &format!("\n\n{statement}")),
    })
}

/// 插入的内容跟随文件的换行符。没打开的文件读到的是原文，Windows 上多是 CRLF。
pub fn with_eol(file: &str, insert: &str) -> String {
    if file.contains("\r\n") {
        insert.replace('\n', "\r\n")
    } else {
        insert.to_owned()
    }
}

pub fn find_bare(text: &str, name: &str) -> Option<(usize, usize)> {
    text.match_indices(name)
        .find_map(|(at, _)| bare_name(text, at).filter(|&(s, e)| s == at && e == at + name.len()))
        .filter(|&(_, end)| !text[end..].trim_start().starts_with('('))
}

/// 声明里用到的类型要 import 什么；和接口里已有的短名撞上时改用全限定名。
pub fn import_edit(
    project: &Project,
    text: &str,
    java: &JavaType,
    mapping: &Mapping,
    declaration: String,
) -> (String, Option<TextEdit>) {
    let mut wanted: Vec<String> = Vec::new();
    let mut out = String::new();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let mut rest = declaration.as_str();
    while let Some(start) = rest.find(part) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let word = &rest[..rest.find(|c| !part(c)).unwrap_or(rest.len())];
        rest = &rest[word.len()..];
        // 小写开头的是方法名、参数名、基本类型，或者已经写了包名。
        let head = word.split('.').next().unwrap_or(word);
        let imports = if head.starts_with(char::is_uppercase) {
            imports_for(project, head, mapping)
        } else {
            Vec::new()
        };
        match imports.as_slice() {
            [fqn] if is_taken(java, fqn) => {
                out.push_str(fqn);
                out.push_str(&word[head.len()..]);
            }
            _ => {
                out.push_str(word);
                wanted.extend(imports);
            }
        }
    }
    out.push_str(rest);
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let import = add_imports(text, java, &wanted);
    (out, import)
}

/// 短名已经被别的 import 或接口自己占用，再 import 一个同名的编译不过。
pub fn is_taken(java: &JavaType, fqn: &str) -> bool {
    let simple = fqn.rsplit('.').next().unwrap_or(fqn);
    let suffix = format!(".{simple}");
    java.name == simple
        || java
            .imports
            .iter()
            .any(|i| i != fqn && simple != "*" && i.ends_with(&suffix))
}

/// 实体里通过 `import java.util.*` 用到的常见类型。
pub const JDK: &[(&str, &[&str])] = &[
    (
        "java.util",
        &[
            "Date",
            "UUID",
            "List",
            "Set",
            "Map",
            "Collection",
            "Calendar",
            "Locale",
            "Currency",
        ],
    ),
    ("java.math", &["BigDecimal", "BigInteger"]),
    (
        "java.time",
        &[
            "LocalDate",
            "LocalDateTime",
            "LocalTime",
            "Instant",
            "OffsetDateTime",
            "OffsetTime",
            "ZonedDateTime",
            "Duration",
            "Year",
            "YearMonth",
        ],
    ),
    ("java.sql", &["Timestamp", "Date", "Time", "Blob", "Clob"]),
];

/// 实体字段的类型 `word` 在 Mapper 里要怎么 import。
pub fn imports_for(project: &Project, word: &str, mapping: &Mapping) -> Vec<String> {
    match word {
        "Param" => return vec![PARAM.into()],
        "Collection" | "List" => return vec![format!("java.util.{word}")],
        "String" | "Integer" | "Long" | "Short" | "Byte" | "Double" | "Float" | "Boolean"
        | "Character" | "Object" | "Number" => return Vec::new(),
        _ if word == mapping.entity => return vec![mapping.entity_fqn.clone()],
        // 父类的类型参数（`BaseEntity<T>` 的 `T`）不是类。
        _ if word.len() == 1 => return Vec::new(),
        _ => {}
    }
    let suffix = format!(".{word}");
    let written = |list: &[String]| list.iter().find(|i| i.ends_with(&suffix)).cloned();
    if let Some(fqn) = written(&mapping.nested_types).or_else(|| written(&mapping.entity_imports)) {
        return vec![fqn];
    }
    let wildcards: Vec<_> = mapping
        .entity_imports
        .iter()
        .filter_map(|i| i.strip_suffix(".*"))
        .collect();
    // 同包的类不用 import，优先于通配 import。
    for package in &mapping.entity_packages {
        let from = JavaType {
            package: package.clone(),
            imports: mapping.entity_imports.clone(),
            ..JavaType::default()
        };
        if let Some((_, found)) = find_java_from(project, word, Some(&from))
            && (found.package == *package || wildcards.contains(&found.package.as_str()))
        {
            return vec![found.fqn];
        }
    }
    if let Some((package, _)) = JDK
        .iter()
        .find(|(package, names)| wildcards.contains(package) && names.contains(&word))
    {
        return vec![format!("{package}{suffix}")];
    }
    if !wildcards.is_empty() {
        // 不知道来自哪个通配 import，照实体的写法全带上，含义和实体里一样。
        return wildcards
            .iter()
            .map(|package| format!("{package}.*"))
            .collect();
    }
    match mapping.entity_packages.first() {
        Some(package) if !package.is_empty() => vec![format!("{package}{suffix}")],
        _ => Vec::new(),
    }
}

pub const PARAM: &str = "org.apache.ibatis.annotations.Param";

/// 补上 `fqns` 里还没有的 import；都有时返回 `None`。
pub fn add_imports(text: &str, java: &JavaType, fqns: &[&str]) -> Option<TextEdit> {
    let mut wanted: Vec<&str> = Vec::new();
    for fqn in fqns {
        let (package, _) = fqn.rsplit_once('.').unwrap_or(("", fqn));
        let known = package.is_empty()
            || package == java.package
            || java
                .imports
                .iter()
                .any(|i| i == fqn || i.strip_suffix(".*") == Some(package));
        if !known && !wanted.contains(fqn) {
            wanted.push(fqn);
        }
    }
    if wanted.is_empty() {
        return None;
    }
    let block: String = wanted.iter().map(|w| format!("import {w};\n")).collect();
    let masked = mask_java(text);
    let line_after = |at: usize| masked[at..].find('\n').map_or(masked.len(), |i| at + i + 1);
    let last_import = masked
        .match_indices("import ")
        .filter(|(i, _)| *i == 0 || masked[..*i].ends_with('\n'))
        .last();
    let (at, new_text) = match last_import {
        Some((i, _)) => (line_after(i), block),
        None => match masked.find("package ") {
            Some(i) => (line_after(i), format!("\n{block}")),
            None => (0, format!("{block}\n")),
        },
    };
    Some(TextEdit {
        range: range(text, at, at),
        text: with_eol(text, &new_text),
    })
}
