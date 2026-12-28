//! 代码生成：Mapper XML、SQL 语句、@Param、数据库代码。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::{DatabaseColumn, Error, Invocation, Project, TextEdit, host};
use serde_json::{Value, json};

use crate::java::{JavaType, Method, parse_java};
use crate::project::find_xml;
use crate::smartjpa::Mapping;
use crate::templates;
use crate::text::{camel_to_snake, snake_to_camel};
use crate::xml::parse_mapper;

#[derive(Clone, Debug)]
pub struct GenSettings {
    /// 生成到哪个模块，相对项目根目录；空为项目根。
    pub module_dir: String,
    pub mapper_dir: String,
    pub base_package: String,
    /// Mapper 接口所在的子包，常见 `mapper` 或 `dao`。
    pub mapper_package: String,
    pub author: String,
    pub lombok: bool,
    pub comments: bool,
    pub entity_suffix: String,
    pub table_prefix: String,
    pub logic_delete: String,
}

impl GenSettings {
    pub fn load() -> Self {
        let mapper_dir = host::setting_string("mapperXmlDir").unwrap_or_default();
        let base_package = host::setting_string("basePackage")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "com.example".into());
        Self {
            module_dir: host::setting_string("moduleDir").unwrap_or_default(),
            mapper_dir: if mapper_dir.trim().is_empty() {
                "src/main/resources/mapper".into()
            } else {
                mapper_dir
            },
            base_package,
            mapper_package: "mapper".into(),
            author: host::setting_string("author").unwrap_or_default(),
            lombok: host::setting_bool("useLombok").unwrap_or(true),
            comments: host::setting_bool("generateComments").unwrap_or(true),
            entity_suffix: host::setting_string("entitySuffix").unwrap_or_default(),
            table_prefix: host::setting_string("tablePrefix").unwrap_or_default(),
            logic_delete: host::setting_string("logicDeleteColumn").unwrap_or_default(),
        }
    }

    /// 面板里的临时设置覆盖 IDE 设置；不写回设置，避免页面操作意外改动全局配置。
    pub fn from_json(value: &Value) -> Self {
        let mut settings = Self::load();
        if let Some(text) = value.get("moduleDir").and_then(Value::as_str) {
            settings.module_dir = text.trim().to_owned();
        }
        if let Some(text) = value.get("mapperDir").and_then(Value::as_str) {
            settings.mapper_dir = if text.trim().is_empty() {
                "src/main/resources/mapper".into()
            } else {
                text.trim().to_owned()
            };
        }
        if let Some(text) = value.get("basePackage").and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            settings.base_package = text.trim().to_owned();
        }
        if let Some(text) = value.get("mapperPackage").and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            settings.mapper_package = text.trim().trim_matches('.').to_owned();
        }
        if let Some(text) = value.get("author").and_then(Value::as_str) {
            settings.author = text.trim().to_owned();
        }
        if let Some(value) = value.get("useLombok").and_then(Value::as_bool) {
            settings.lombok = value;
        }
        if let Some(value) = value.get("generateComments").and_then(Value::as_bool) {
            settings.comments = value;
        }
        if let Some(text) = value.get("entitySuffix").and_then(Value::as_str) {
            settings.entity_suffix = text.trim().to_owned();
        }
        if let Some(text) = value.get("tablePrefix").and_then(Value::as_str) {
            settings.table_prefix = text.trim().to_owned();
        }
        if let Some(text) = value.get("logicDeleteColumn").and_then(Value::as_str) {
            settings.logic_delete = text.trim().to_owned();
        }
        settings
    }

    pub fn to_json(&self) -> Value {
        json!({
            "moduleDir": self.module_dir,
            "mapperDir": self.mapper_dir,
            "basePackage": self.base_package,
            "mapperPackage": self.mapper_package,
            "author": self.author,
            "useLombok": self.lombok,
            "generateComments": self.comments,
            "entitySuffix": self.entity_suffix,
            "tablePrefix": self.table_prefix,
            "logicDeleteColumn": self.logic_delete,
        })
    }
}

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
    let mapping = crate::smartjpa::mapping_for(project, java, None);
    let text = project.read_file(java_path).unwrap_or_default();
    let body = mapper_xml_body(java, &text, mapping);
    project.write_file(&path, &body)?;
    Ok(path)
}

/// 没找到接口的 XML，不等于没有：可能有语法错误，或 namespace 对不上。这时不能生成新的。
fn ensure_no_unusable_xml(project: &Project, java: &JavaType, path: &str) -> Result<(), Error> {
    let mut candidates = crate::project::xml_candidates(project, java);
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
fn new_xml_path(project: &Project, java_path: &str, java: &JavaType, mapper_dir: &str) -> String {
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
        let dir = mapper_dir.trim().trim_matches('/');
        let dir = if dir.is_empty() {
            "src/main/resources/mapper"
        } else {
            dir
        };
        format!("{module}{dir}")
    } else {
        java_path.rsplit_once('/').map_or("", |(d, _)| d).to_owned()
    };
    format!("{dir}/{}.xml", java.name)
}

pub fn mapper_xml_body(java: &JavaType, java_text: &str, mapping: Option<Mapping>) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\" \"https://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n");
    out.push_str(&format!("<mapper namespace=\"{}\">\n", java.fqn));
    let mapping = mapping.map(|mut mapping| {
        out.push_str(&result_map_block(&mapping));
        mapping.result_map = Some("BaseResultMap".into());
        mapping
    });
    for method in java
        .methods
        .iter()
        .filter(|m| m.is_abstract() && !m.has_annotation_sql())
    {
        out.push('\n');
        out.push_str(&statement_snippet(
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

fn result_map_block(mapping: &Mapping) -> String {
    let mut out = format!(
        "\n    <resultMap id=\"BaseResultMap\" type=\"{}\">\n",
        mapping.entity_fqn
    );
    let key = mapping.key.as_deref().unwrap_or("id");
    for c in &mapping.columns {
        let tag = if c.property == key { "id" } else { "result" };
        out.push_str(&format!(
            "        <{tag} column=\"{}\" property=\"{}\"/>\n",
            c.column, c.property
        ));
    }
    out.push_str("    </resultMap>\n");
    out
}

/// 按方法名开头判断语句类型；认不出的当查询。
fn statement_tag(name: &str) -> &'static str {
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

/// `<select>` 的结果属性：`List<Order>` 取元素类型，写全限定名。
fn result_attr(java: &JavaType, java_text: &str, ty: &str, mapping: Option<&Mapping>) -> String {
    let mut ty = ty.trim();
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
    let ty = ty.trim_end_matches("[]");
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
    } else {
        crate::smartjpa::imports_of(java_text)
            .into_iter()
            .find(|i| i.ends_with(&suffix))
            .unwrap_or_else(|| format!("{}{suffix}", java.package))
    };
    format!(" resultType=\"{fqn}\"")
}

/// 生成单条语句：方法名能推导 SQL 时写全，否则给出标签和待补的正文。
pub fn statement_snippet(
    java: &JavaType,
    java_text: &str,
    method: &Method,
    mapping: Option<&Mapping>,
) -> String {
    if let Some(generated) = mapping.and_then(|m| crate::smartjpa::generate(&method.name, m)) {
        return generated.xml;
    }
    let tag = statement_tag(&method.name);
    let result = if tag == "select" {
        result_attr(java, java_text, &method.return_type, mapping)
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
    let mapping = crate::smartjpa::mapping_for(project, java, Some(&text));
    let java_text = project.read_file(java_path).unwrap_or_default();
    let snippet = statement_snippet(java, &java_text, method, mapping.as_ref());
    let at = text
        .rfind("</mapper>")
        .ok_or_else(|| Error::Invalid(tr!("{path} 里没有 </mapper>", "{path} has no </mapper>")))?;
    let at = text[..at].trim_end().len();
    let edit = TextEdit {
        range: crate::text::range(&text, at, at),
        text: format!("\n\n{snippet}"),
    };
    Ok((path, vec![edit]))
}

/// 给方法参数补 `@Param` 和它的 import；都有时没有编辑。
pub fn param_edits(doc_text: &str, java: &JavaType, method: &Method) -> Vec<TextEdit> {
    let mut edits: Vec<_> = method
        .params
        .iter()
        .filter(|p| !p.has_annotation("Param") && !p.is_special())
        .map(|param| {
            let blank = doc_text[param.start..].len() - doc_text[param.start..].trim_start().len();
            let at = param.start + blank;
            TextEdit {
                range: crate::text::range(doc_text, at, at),
                text: format!("@Param(\"{}\") ", param.name),
            }
        })
        .collect();
    if !edits.is_empty() {
        edits.extend(crate::smartjpa::add_imports(
            doc_text,
            java,
            &[crate::smartjpa::PARAM],
        ));
    }
    edits
}

fn entity_source_with_template(
    table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
    template: &str,
) -> (String, String) {
    let class_name = entity_class_name(table, settings);
    let values = entity_values(table, columns, settings, &class_name);
    (class_name, templates::render(template, &values))
}

fn entity_class_name(table: &str, settings: &GenSettings) -> String {
    let mut class_name = snake_to_camel(strip_prefix(table, &settings.table_prefix), true);
    if !settings.entity_suffix.is_empty() {
        class_name.push_str(&settings.entity_suffix);
    }
    class_name
}

fn entity_values(
    table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
    class_name: &str,
) -> BTreeMap<String, String> {
    let mut values = base_values(class_name, settings);
    values.insert("table".into(), table.to_owned());
    values.insert("imports".into(), entity_imports(columns, settings));
    values.insert("annotations".into(), entity_annotations(table, settings));
    values.insert(
        "fields".into(),
        columns
            .iter()
            .map(|column| entity_field(column, settings))
            .collect(),
    );
    values
}

fn entity_imports(columns: &[DatabaseColumn], settings: &GenSettings) -> String {
    let logic_delete = !settings.logic_delete.is_empty()
        && columns.iter().any(|c| c.name == settings.logic_delete);
    let key = columns.iter().any(|c| c.primary_key);
    let uses = |ty: &str| columns.iter().any(|c| java_type(&c.data_type) == ty);
    let annotation = "com.baomidou.mybatisplus.annotation";
    let mut out = String::new();
    for (needed, name) in [
        (key, format!("{annotation}.IdType")),
        (key, format!("{annotation}.TableId")),
        (logic_delete, format!("{annotation}.TableLogic")),
        (true, format!("{annotation}.TableName")),
        (settings.lombok, "lombok.Data".into()),
        (uses("BigDecimal"), "java.math.BigDecimal".into()),
        (uses("LocalDate"), "java.time.LocalDate".into()),
        (uses("LocalDateTime"), "java.time.LocalDateTime".into()),
        (uses("LocalTime"), "java.time.LocalTime".into()),
    ] {
        if needed {
            out.push_str(&format!("import {name};\n"));
        }
    }
    out
}

fn entity_annotations(table: &str, settings: &GenSettings) -> String {
    let mut out = String::new();
    if settings.comments {
        let about = tr!(
            "数据表 {table} 对应的实体。",
            "The entity of the table {table}."
        );
        out.push_str(&format!("/**\n * {about}\n"));
        if !settings.author.is_empty() {
            out.push_str(&format!(" *\n * @author {}\n", settings.author));
        }
        out.push_str(" */\n");
    }
    if settings.lombok {
        out.push_str("@Data\n");
    }
    out.push_str(&format!("@TableName(\"{table}\")\n"));
    out
}

fn entity_field(column: &DatabaseColumn, settings: &GenSettings) -> String {
    let mut out = String::new();
    if settings.comments
        && let Some(comment) = column.comment.as_deref().filter(|c| !c.trim().is_empty())
    {
        out.push_str(&format!("    /** {} */\n", comment.trim()));
    }
    if column.primary_key {
        out.push_str("    @TableId(type = IdType.AUTO)\n");
    }
    if column.name == settings.logic_delete && !settings.logic_delete.is_empty() {
        out.push_str("    @TableLogic\n");
    }
    out.push_str(&format!(
        "    private {} {};\n\n",
        java_type(&column.data_type),
        snake_to_camel(&column.name, false)
    ));
    out
}

fn base_values(class_name: &str, settings: &GenSettings) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    values.insert("basePackage".into(), settings.base_package.clone());
    values.insert("mapperPackage".into(), settings.mapper_package.clone());
    values.insert("class".into(), class_name.to_owned());
    values.insert("entity".into(), class_name.to_owned());
    values.insert("author".into(), settings.author.clone());
    values.insert("route".into(), camel_to_snake(class_name));
    values.insert("imports".into(), String::new());
    values.insert("annotations".into(), String::new());
    values.insert("fields".into(), String::new());
    values.insert("body".into(), String::new());
    values
}

fn strip_prefix<'a>(name: &'a str, prefixes: &str) -> &'a str {
    for prefix in prefixes.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(rest) = name.strip_prefix(prefix) {
            return rest;
        }
    }
    name
}

fn java_type(db: &str) -> &'static str {
    let ty = db.to_ascii_lowercase();
    let one = ty.contains("(1)");
    // `timestamp(6) without time zone`、`int unsigned` 只看第一个词。
    let name = ty
        .split(|c: char| c == '(' || c.is_whitespace())
        .next()
        .unwrap_or("");
    match name {
        "tinyint" | "bit" if one => "Boolean",
        "bool" | "boolean" | "bit" => "Boolean",
        "bigint" | "int8" | "bigserial" | "serial8" => "Long",
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "int2" | "int4" | "serial"
        | "smallserial" | "serial4" | "year" => "Integer",
        "decimal" | "numeric" | "number" | "money" | "smallmoney" => "BigDecimal",
        "double" | "float" | "float4" | "float8" | "real" => "Double",
        "date" => "LocalDate",
        "time" | "timetz" => "LocalTime",
        "datetime" | "datetime2" | "smalldatetime" | "timestamp" | "timestamptz" => "LocalDateTime",
        "blob" | "tinyblob" | "mediumblob" | "longblob" | "binary" | "varbinary" | "bytea"
        | "image" => "byte[]",
        _ => "String",
    }
}

pub fn write_new(project: &Project, path: &str, text: &str) -> Result<(), Error> {
    if project.exists(path)? {
        return Err(Error::Invalid(tr!(
            "文件已存在：{path}",
            "The file already exists: {path}"
        )));
    }
    project.write_file(path, text)
}

#[derive(Clone, Debug)]
pub struct GeneratedFile {
    pub kind: &'static str,
    pub path: String,
    pub content: String,
    /// new：新文件；existing：已存在将跳过；merge：实体可增量补字段。
    pub status: &'static str,
}

impl GeneratedFile {
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "path": self.path,
            "content": self.content,
            "status": self.status,
        })
    }
}

/// 只渲染不落盘，面板预览和写入共用同一份内容，避免预览与实际生成不一致。
pub fn render_bundle(
    project: &Project,
    table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
) -> Result<Vec<GeneratedFile>, Error> {
    let class_name = entity_class_name(table, settings);
    let module = settings.module_dir.replace('\\', "/");
    let module = match module.trim_matches('/') {
        "" => String::new(),
        dir => format!("{dir}/"),
    };
    let package_path = settings.base_package.replace('.', "/");
    let paths = [
        (
            "entity",
            format!("{module}src/main/java/{package_path}/entity/{class_name}.java"),
        ),
        (
            "mapper",
            format!(
                "{module}src/main/java/{package_path}/{}/{class_name}Mapper.java",
                settings.mapper_package.replace('.', "/")
            ),
        ),
        (
            "xml",
            format!(
                "{module}{}/{class_name}Mapper.xml",
                settings.mapper_dir.trim_end_matches('/')
            ),
        ),
        (
            "service",
            format!("{module}src/main/java/{package_path}/service/{class_name}Service.java"),
        ),
        (
            "serviceImpl",
            format!(
                "{module}src/main/java/{package_path}/service/impl/{class_name}ServiceImpl.java"
            ),
        ),
        (
            "controller",
            format!("{module}src/main/java/{package_path}/controller/{class_name}Controller.java"),
        ),
    ];

    let mut values = base_values(&class_name, settings);
    values.insert("table".into(), table.to_owned());
    values.insert(
        "body".into(),
        xml_body(table, &class_name, columns, settings),
    );
    let entity_template = templates::load("entity");
    let (_, entity) = entity_source_with_template(table, columns, settings, &entity_template);
    let mapper = templates::render(&templates::load("mapper"), &values);
    let xml = templates::render(&templates::load("xml"), &values);
    let service = templates::render(&templates::load("service"), &values);
    let service_impl = templates::render(&templates::load("serviceImpl"), &values);
    let controller = templates::render(&templates::load("controller"), &values);
    let generated = [
        ("entity", entity),
        ("mapper", mapper),
        ("xml", xml),
        ("service", service),
        ("serviceImpl", service_impl),
        ("controller", controller),
    ];

    let mut files = Vec::new();
    for ((kind, path), (_, content)) in paths.iter().zip(generated.iter()) {
        let exists = project.exists(path).unwrap_or(false);
        let (content, status) = if exists && *kind == "entity" {
            let current = project.read_file(path)?;
            match merge_entity_source(&current, table, columns, settings) {
                Some(merged) if merged != current => (merged, "merge"),
                _ => (current, "existing"),
            }
        } else if exists {
            (content.clone(), "existing")
        } else {
            (content.clone(), "new")
        };
        files.push(GeneratedFile {
            kind,
            path: path.clone(),
            content,
            status,
        });
    }
    Ok(files)
}

/// 生成的 XML 自带 resultMap 和全列片段，按方法名生成 SQL 时会用到。
fn xml_body(
    table: &str,
    class_name: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
) -> String {
    let mapping = Mapping {
        entity: class_name.to_owned(),
        entity_fqn: format!("{}.entity.{class_name}", settings.base_package),
        table: table.to_owned(),
        key: columns
            .iter()
            .find(|c| c.primary_key)
            .map(|c| snake_to_camel(&c.name, false)),
        columns: columns
            .iter()
            .map(|c| crate::smartjpa::Column {
                property: snake_to_camel(&c.name, false),
                column: c.name.clone(),
                ty: java_type(&c.data_type).to_owned(),
            })
            .collect(),
        ..Mapping::default()
    };
    let names: Vec<_> = columns.iter().map(|c| c.name.as_str()).collect();
    format!(
        "{}\n    <sql id=\"Base_Column_List\">\n        {}\n    </sql>\n",
        result_map_block(&mapping),
        names.join(", ")
    )
}

/// 写入预览结果：已有文件默认跳过，实体仅在用户确认后按字段增量追加。
pub fn apply_bundle(
    project: &Project,
    files: &[GeneratedFile],
    merge_entity: bool,
) -> Result<Vec<Value>, Error> {
    let mut results = Vec::new();
    for file in files {
        let action = if file.status == "new" {
            project.write_file(&file.path, &file.content)?;
            "created"
        } else if file.kind == "entity" && file.status == "merge" && merge_entity {
            project.write_file(&file.path, &file.content)?;
            "merged"
        } else {
            "skipped"
        };
        results.push(json!({
            "kind": file.kind,
            "path": file.path,
            "status": file.status,
            "action": action,
        }));
    }
    Ok(results)
}

/// 只补缺失字段，保留已有字段、方法、注解和手写代码。
fn merge_entity_source(
    source: &str,
    table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
) -> Option<String> {
    let ty = parse_java(source)?;
    let existing: BTreeSet<String> = ty.fields.iter().map(|field| field.name.clone()).collect();
    let missing: Vec<&DatabaseColumn> = columns
        .iter()
        .filter(|column| !existing.contains(&snake_to_camel(&column.name, false)))
        .collect();
    if missing.is_empty() {
        return Some(source.to_owned());
    }
    let mut out = source[..ty.body_end].trim_end().to_owned();
    out.push('\n');
    for column in &missing {
        out.push_str(&entity_field(column, settings));
    }
    out.push_str(&source[ty.body_end..]);
    Some(merge_entity_imports(&out, table, columns, settings))
}

fn merge_entity_imports(
    source: &str,
    _table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
) -> String {
    let imports = entity_imports(columns, settings);
    let mut out = source.to_owned();
    let mut insert_at = out.find(";\n").map_or(0, |at| at + 2);
    for line in imports.lines() {
        if line.trim().is_empty() || out.contains(line) {
            continue;
        }
        let addition = format!("{line}\n");
        out.insert_str(insert_at, &addition);
        insert_at += addition.len();
    }
    out
}

/// 从数据库生成一套代码，返回生成的文件列表；已有文件时整体报错，避免半套文件。
pub fn generate_from_table(
    project: &Project,
    table: &str,
    columns: &[DatabaseColumn],
    settings: &GenSettings,
) -> Result<Vec<String>, Error> {
    let files = render_bundle(project, table, columns, settings)?;
    if let Some(existing) = files
        .iter()
        .find(|file| project.exists(&file.path).unwrap_or(false))
    {
        return Err(Error::Invalid(tr!(
            "文件已存在：{}",
            "The file already exists: {}",
            existing.path
        )));
    }
    for file in &files {
        write_new(project, &file.path, &file.content)?;
    }
    Ok(files.into_iter().map(|file| file.path).collect())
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
        .and_then(|r| crate::text::byte_at(&doc.text, r.start))
        .unwrap_or(0);
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end)
        .or_else(|| java.methods.iter().find(|m| m.is_abstract()))
        .ok_or_else(|| {
            Error::Invalid(tr!(
                "光标不在 Mapper 方法内",
                "The caret is not in a mapper method"
            ))
        })?;
    let (xml_path, edits) = generate_statement_edits(&project, &editor.path(), &java, method)?;
    let created = !edits.is_empty();
    if created {
        let version = project.document(&xml_path)?.version;
        project.apply_document_edits(&xml_path, version, &edits)?;
    }
    let text = project.read_file(&xml_path)?;
    let line = parse_mapper(&text)
        .and_then(|xml| xml.statement(&method.name).map(|s| s.start))
        .map_or(0, |at| crate::text::line_of(&text, at));
    host::open_location(&xml_path, line, 0)?;
    Ok(if created {
        tr!("已生成语句：{}", "Generated the statement {}", method.name)
    } else {
        tr!(
            "语句已在 XML 中：{}",
            "The statement is already in the XML: {}",
            method.name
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
        .and_then(|r| crate::text::byte_at(&doc.text, r.start))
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
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn generates_files_without_overwriting_existing_sources() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        let settings = GenSettings::load();
        let columns = [DatabaseColumn {
            name: "id".into(),
            data_type: "BIGINT".into(),
            primary_key: true,
            ..Default::default()
        }];
        let paths = generate_from_table(&project, "demo", &columns, &settings).unwrap();
        assert_eq!(paths.len(), 6);
        assert!(paths.iter().all(|path| project.exists(path).unwrap()));
        assert!(generate_from_table(&project, "demo", &columns, &settings).is_err());
    }

    #[test]
    fn existing_mapper_xml_is_reused_instead_of_overwritten() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        let java =
            parse_java("package example; @Mapper interface DemoMapper { void find(); }").unwrap();
        mock.add_file(
            "mapper/DemoMapper.xml",
            "<mapper namespace=\"example.DemoMapper\"></mapper>",
        );
        let path = ensure_mapper_xml(&project, "src/DemoMapper.java", &java).unwrap();
        assert_eq!(
            project.read_file(&path).unwrap(),
            "<mapper namespace=\"example.DemoMapper\"></mapper>"
        );
    }

    #[test]
    fn generate_statement_edits_appends_into_existing_xml() {
        let mock = MockHost::install();
        mock.add_file(
            "src/main/resources/mapper/DemoMapper.xml",
            "<mapper namespace=\"example.DemoMapper\">\n</mapper>",
        );
        let project = mock.invocation().project().unwrap();
        let java = parse_java(
            "package example; @Mapper interface DemoMapper { int deleteById(Long id); }",
        )
        .unwrap();
        let method = &java.methods[0];
        let (path, edits) = generate_statement_edits(
            &project,
            "src/main/java/example/DemoMapper.java",
            &java,
            method,
        )
        .unwrap();
        assert!(path.ends_with("DemoMapper.xml"));
        assert_eq!(edits.len(), 1);
        assert!(
            edits[0].text.contains("<delete id=\"deleteById\""),
            "{}",
            edits[0].text
        );
        // 没有实体推不出表名，只给标签；delete 不能带 resultType。
        assert!(
            edits[0]
                .text
                .contains("<delete id=\"deleteById\">\n        <!-- TODO")
        );
    }

    #[test]
    fn generate_statement_edits_creates_missing_xml() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        let java = parse_java(
            "package example; @Mapper interface OrderMapper { Order selectById(Long id); }",
        )
        .unwrap();
        let method = &java.methods[0];
        let (path, edits) = generate_statement_edits(
            &project,
            "src/main/java/example/OrderMapper.java",
            &java,
            method,
        )
        .unwrap();
        assert!(edits.is_empty(), "新建 XML 时内容已写入，不应返回编辑");
        assert_eq!(path, "src/main/resources/mapper/OrderMapper.xml");
        let text = project.read_file(&path).unwrap();
        assert!(text.contains("namespace=\"example.OrderMapper\""));
        assert!(text.contains("id=\"selectById\""));
    }

    const ORDER: &str = "package a.entity;\nimport java.math.BigDecimal;\npublic class Order {\n  @TableId\n  private Long id;\n  private String orderNo;\n}";

    #[test]
    fn a_new_xml_goes_next_to_its_siblings_in_another_module() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file("/p/api/order/src/main/java/a/entity/Order.java", ORDER);
        let mapper = "package a.dao;\nimport a.entity.Order;\nimport a.dto.Row;\npublic interface OrderMapper extends BaseMapper<Order> {\n  Order selectOneByOrderNo(String orderNo);\n  List<Row> pageRows(Long id);\n  int closeAll(Long id);\n  int updateFlag(Long id);\n}";
        let path = "/p/api/order/src/main/java/a/dao/OrderMapper.java";
        mock.add_file(path, mapper);
        mock.add_file(
            "/p/order/src/main/resources/mapper/order/UserMapper.xml",
            "<mapper namespace=\"a.dao.UserMapper\"></mapper>",
        );
        mock.on_search(|query, _| {
            assert_eq!(query.include, ["*.xml"]);
            let hit = |path: &str| openidea_plugin::TextMatch {
                location: openidea_plugin::Location {
                    path: path.into(),
                    range: Default::default(),
                },
                line: String::new(),
            };
            Ok(openidea_plugin::TextSearch {
                matches: if query.pattern == "namespace=\"a.dao." {
                    vec![
                        hit("/p/order/target/classes/mapper/order/UserMapper.xml"),
                        hit("/p/order/src/main/resources/mapper/order/UserMapper.xml"),
                    ]
                } else {
                    Vec::new()
                },
                limit_hit: false,
            })
        });
        let project = host::project_of(path).unwrap();
        let java = parse_java(mapper).unwrap();
        let xml_path = ensure_mapper_xml(&project, path, &java).unwrap();
        assert_eq!(
            xml_path,
            "/p/order/src/main/resources/mapper/order/OrderMapper.xml"
        );
        let xml = project.read_file(&xml_path).unwrap();
        for part in [
            "<id column=\"id\" property=\"id\"/>",
            "<result column=\"order_no\" property=\"orderNo\"/>",
            "<select id=\"selectOneByOrderNo\" resultMap=\"BaseResultMap\">",
            "order_no = #{orderNo,jdbcType=VARCHAR}",
            "<select id=\"pageRows\" resultType=\"a.dto.Row\">",
            "<update id=\"updateFlag\">",
        ] {
            assert!(xml.contains(part), "{part} not in\n{xml}");
        }
        assert!(parse_mapper(&xml).unwrap().statements.len() == 4);
    }

    #[test]
    fn a_new_xml_without_siblings_goes_to_the_mapper_module() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        let mapper = "package a.dao;\npublic interface OrderMapper {}";
        let path = "/p/order/src/main/java/a/dao/OrderMapper.java";
        mock.add_file(path, mapper);
        let project = host::project_of(path).unwrap();
        let java = parse_java(mapper).unwrap();
        assert_eq!(
            ensure_mapper_xml(&project, path, &java).unwrap(),
            "/p/order/src/main/resources/mapper/OrderMapper.xml"
        );
    }

    #[test]
    fn param_annotations_keep_the_spacing_and_bring_their_import() {
        let source = "package a;\n\npublic interface M {\n  int f(IPage<A> page, Long id, @Param(\"x\") String x);\n}";
        let java = parse_java(source).unwrap();
        let mut edits = param_edits(source, &java, &java.methods[0]);
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.character)));
        let mut out = source.to_owned();
        for edit in &edits {
            let at = openidea_plugin::text::offset(&out, edit.range.start).unwrap();
            out.insert_str(at, &edit.text);
        }
        assert!(
            out.contains("f(IPage<A> page, @Param(\"id\") Long id, @Param(\"x\") String x)"),
            "{out}"
        );
        assert_eq!(
            out.matches("import org.apache.ibatis.annotations.Param;")
                .count(),
            1
        );
    }

    #[test]
    fn table_code_compiles_on_its_own_and_lands_in_the_module() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        let settings = GenSettings {
            module_dir: "order/order-service/".into(),
            table_prefix: "t_".into(),
            ..GenSettings::load()
        };
        let column = |name: &str, ty: &str| DatabaseColumn {
            name: name.into(),
            data_type: ty.into(),
            primary_key: name == "id",
            ..Default::default()
        };
        let columns = [
            column("id", "int8"),
            column("amount", "numeric(10,2)"),
            column("created_at", "timestamp(6) without time zone"),
            column("due", "date"),
            column("paid", "tinyint(1)"),
            column("lasts", "interval"),
        ];
        let files = render_bundle(&project, "t_order", &columns, &settings).unwrap();
        let file = |kind: &str| files.iter().find(|f| f.kind == kind).unwrap();
        let entity = &file("entity").content;
        for part in [
            "import java.math.BigDecimal;",
            "import java.time.LocalDate;",
            "import java.time.LocalDateTime;",
            "private Long id;",
            "private LocalDate due;",
            "private Boolean paid;",
            "private String lasts;",
        ] {
            assert!(entity.contains(part), "{part} not in\n{entity}");
        }
        assert_eq!(
            file("xml").path,
            "order/order-service/src/main/resources/mapper/OrderMapper.xml"
        );
        assert!(
            file("xml")
                .content
                .contains("<id column=\"id\" property=\"id\"/>")
        );
        assert!(file("xml").content.contains("id, amount, created_at"));
        assert!(
            files
                .iter()
                .all(|f| f.path.starts_with("order/order-service/src/main/"))
        );
    }
}
