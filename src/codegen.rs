//! 代码生成：Mapper XML、SQL 语句、@Param、MyBatis-Plus CRUD、数据库代码。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::{DatabaseColumn, Error, Invocation, Project, TextEdit, host};
use serde_json::{Value, json};

use crate::java::{JavaType, Method, parse_java};
use crate::naming::{Op, parse_method_name, where_clause};
use crate::project::{find_xml, id_field, table_of};
use crate::templates;
use crate::text::{camel_to_snake, snake_to_camel};
use crate::xml::property_to_column;

#[derive(Clone, Debug)]
pub struct GenSettings {
    pub mapper_dir: String,
    pub base_package: String,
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
            mapper_dir: if mapper_dir.trim().is_empty() {
                "src/main/resources/mapper".into()
            } else {
                mapper_dir
            },
            base_package,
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
            "mapperDir": self.mapper_dir,
            "basePackage": self.base_package,
            "author": self.author,
            "useLombok": self.lombok,
            "generateComments": self.comments,
            "entitySuffix": self.entity_suffix,
            "tablePrefix": self.table_prefix,
            "logicDeleteColumn": self.logic_delete,
        })
    }
}

/// 生成 Mapper XML；已存在时返回已有路径，不覆盖。
pub fn ensure_mapper_xml(
    project: &Project,
    java_path: &str,
    java: &JavaType,
) -> Result<String, Error> {
    if let (Some(path), Some(_)) = find_xml(project, java) {
        return Ok(path);
    }
    let settings = GenSettings::load();
    let path = if settings.mapper_dir.trim().is_empty() {
        let dir = java_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        format!("{dir}/{}.xml", java.name)
    } else {
        format!(
            "{}/{}.xml",
            settings.mapper_dir.trim_end_matches('/'),
            java.name
        )
    };
    let entity = crate::project::entity_for_mapper(project, java);
    let body = mapper_xml_body(java, entity.as_ref());
    project.write_file(&path, &body)?;
    Ok(path)
}

pub fn mapper_xml_body(java: &JavaType, entity: Option<&JavaType>) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\" \"https://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n");
    out.push_str(&format!("<mapper namespace=\"{}\">\n", java.fqn));
    // 有实体类型时先生成 resultMap，语句才能把列映射回属性。
    if let Some(result_map) = result_map_block(entity) {
        out.push_str(&result_map);
    }
    for method in java
        .methods
        .iter()
        .filter(|m| m.is_abstract() && m.sql_annotation().is_none())
    {
        let tag = statement_tag(&method.name);
        let parsed = parse_method_name(&method.name);
        let result = method.return_type.trim();
        let result_type = if result.is_empty() || result == "void" {
            String::new()
        } else {
            format!(" resultType=\"{result}\"")
        };
        if let Some(parsed) = parsed {
            let sql = statement_sql_for(&parsed);
            out.push_str(&format!(
                "\n    <{tag} id=\"{}\"{result_type}>\n",
                method.name
            ));
            out.push_str(&format!("        {sql}\n"));
            out.push_str(&format!("    </{tag}>\n"));
        } else {
            out.push_str(&format!(
                "\n    <{tag} id=\"{}\"{result_type}>\n",
                method.name
            ));
            out.push_str("        <!-- TODO: 补充 SQL -->\n");
            out.push_str(&format!("    </{tag}>\n"));
        }
    }
    out.push_str("\n</mapper>\n");
    out
}

/// 按实体字段生成 `<resultMap>`，列名按驼峰转下划线。
fn result_map_block(entity: Option<&JavaType>) -> Option<String> {
    let entity = entity?;
    let type_name = entity.fqn.clone();
    let mut out = String::new();
    out.push_str("\n    <resultMap id=\"BaseResultMap\" type=\"");
    out.push_str(&type_name);
    out.push_str("\">\n");
    for field in &entity.fields {
        let column = property_to_column(&field.name);
        out.push_str(&format!(
            "        <result column=\"{column}\" property=\"{}\"/>\n",
            field.name
        ));
    }
    out.push_str("    </resultMap>\n");
    Some(out)
}

fn statement_tag(name: &str) -> &'static str {
    match parse_method_name(name).map(|p| p.action) {
        Some(a) if a == "insert" => "insert",
        Some(a) if a == "update" => "update",
        Some(a) if a == "delete" => "delete",
        _ => "select",
    }
}

fn statement_sql_for(parsed: &crate::naming::ParsedName) -> String {
    let table = "table_name";
    match parsed.action.as_str() {
        "update" => {
            let sets = parsed
                .conditions
                .iter()
                .filter(|c| c.op == Op::Eq)
                .map(|c| format!("{} = #{{{}}}", c.column, c.property))
                .collect::<Vec<_>>()
                .join(",\n            ");
            format!(
                "UPDATE {table}\n        SET {}\n        {}",
                if sets.is_empty() {
                    "updated_at = NOW()"
                } else {
                    &sets
                },
                where_clause(parsed).trim_start()
            )
        }
        "delete" => format!("DELETE FROM {table}{}", where_clause(parsed)),
        "insert" => format!(
            "INSERT INTO {table}\n        ({})\n        VALUES ({})",
            "columns", "values"
        ),
        _ => format!(
            "SELECT *\n        FROM {table}{}{}",
            where_clause(parsed),
            crate::naming::order_clause(parsed)
        ),
    }
}

/// 生成单条语句 XML 片段。
pub fn statement_snippet(java: &JavaType, method: &Method, entity: Option<&JavaType>) -> String {
    let tag = statement_tag(&method.name);
    let parsed = parse_method_name(&method.name);
    let table = entity
        .map(|e| table_of(e, ""))
        .unwrap_or_else(|| camel_to_snake(&java.name));
    let sql = match parsed {
        Some(parsed) => match parsed.action.as_str() {
            "update" => {
                let sets = entity
                    .map(|e| {
                        e.fields
                            .iter()
                            .filter(|f| !parsed.conditions.iter().any(|c| c.property == f.name))
                            .map(|f| format!("{} = #{{{}}}", camel_to_snake(&f.name), f.name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                format!(
                    "UPDATE {table}\n        SET {}\n        {}",
                    if sets.is_empty() {
                        "updated_at = NOW()".to_owned()
                    } else {
                        sets.join(",\n            ")
                    },
                    where_clause(&parsed).trim_start()
                )
            }
            "delete" => format!("DELETE FROM {table}{}", where_clause(&parsed)),
            "insert" => {
                let cols = entity
                    .map(|e| {
                        e.fields
                            .iter()
                            .map(|f| camel_to_snake(&f.name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let vals = entity
                    .map(|e| {
                        e.fields
                            .iter()
                            .map(|f| format!("#{{{}}}", f.name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                format!(
                    "INSERT INTO {table}\n        ({})\n        VALUES ({})",
                    cols.join(", "),
                    vals.join(", ")
                )
            }
            _ => format!(
                "SELECT {}\n        FROM {table}{}{}",
                if parsed.action == "count" {
                    "COUNT(*)"
                } else {
                    "*"
                },
                where_clause(&parsed),
                crate::naming::order_clause(&parsed)
            ),
        },
        None => "/* TODO: 补充 SQL */".into(),
    };
    let result = if method.return_type.is_empty() || method.return_type == "void" {
        String::new()
    } else {
        format!(" resultType=\"{}\"", method.return_type)
    };
    format!(
        "\n    <{tag} id=\"{}\"{result}>\n        {sql}\n    </{tag}>\n",
        method.name
    )
}

/// 在 Mapper XML 末尾插入一条语句。
pub fn add_statement(project: &Project, xml_path: &str, snippet: &str) -> Result<(), Error> {
    let text = project.read_file(xml_path)?;
    let Some(at) = text.rfind("</mapper>") else {
        return Err(Error::Invalid("找不到 </mapper>".into()));
    };
    let mut out = text[..at].trim_end().to_owned();
    out.push('\n');
    out.push_str(snippet);
    out.push('\n');
    out.push_str(&text[at..]);
    project.write_file(xml_path, &out)
}

/// 为 Mapper 方法生成 XML 语句：
/// 已存在 XML 时返回插入编辑（可撤销），XML 不存在时按约定路径创建整个文件并返回 `None` 表示已写入。
pub type StatementEdit = (String, Option<Vec<TextEdit>>);

pub fn generate_statement_edits(
    project: &Project,
    java_path: &str,
    java: &JavaType,
    method: &Method,
) -> Result<Option<StatementEdit>, Error> {
    let (existing_path, existing_xml) = find_xml(project, java);
    if let Some(xml) = existing_xml.as_ref()
        && xml.statement(&method.name).is_some()
    {
        return Ok(Some((existing_path.unwrap_or_default(), None)));
    }
    let entity = crate::project::entity_for_mapper(project, java);
    let snippet = statement_snippet(java, method, entity.as_ref());
    if let (Some(path), Some(_)) = (existing_path, existing_xml) {
        let text = project.read_file(&path)?;
        let at = text
            .rfind("</mapper>")
            .ok_or_else(|| Error::Invalid("找不到 </mapper>".into()))?;
        let insert_at = text[..at].trim_end().len();
        let insert = format!("\n{snippet}\n");
        return Ok(Some((
            path,
            Some(vec![TextEdit {
                range: crate::text::range(&text, insert_at, insert_at),
                text: insert,
            }]),
        )));
    }
    let path = ensure_mapper_xml(project, java_path, java)?;
    Ok(Some((path, None)))
}

/// 生成 @Param 注解编辑。
pub fn param_edits(doc_text: &str, method: &Method) -> Vec<TextEdit> {
    let mut edits = Vec::new();
    for param in &method.params {
        if param.has_annotation("Param") {
            continue;
        }
        let insert = format!("@Param(\"{}\") ", param.name);
        edits.push(TextEdit {
            range: crate::text::range(doc_text, param.start, param.start),
            text: insert,
        });
    }
    edits
}

/// 生成 MyBatis-Plus CRUD 方法文本。
pub fn crud_methods(entity: &JavaType) -> String {
    let name = &entity.name;
    // 主键字段决定按主键查询/更新/删除方法的参数名，@TableId 优先。
    let id = id_field(entity)
        .map(|f| f.name.clone())
        .unwrap_or_else(|| "id".to_owned());
    let mut out = String::new();
    out.push_str(&format!("\n    /** 按条件查询 {} 列表 */\n", name));
    out.push_str(&format!(
        "    List<{name}> selectList(Wrapper<{name}> wrapper);\n"
    ));
    out.push_str(&format!("\n    /** 分页查询 {} */\n", name));
    out.push_str(&format!(
        "    IPage<{name}> selectPage(IPage<{name}> page, Wrapper<{name}> wrapper);\n"
    ));
    out.push_str(&format!("\n    /** 按主键查询 {} */\n", name));
    out.push_str(&format!("    {name} selectById(Serializable {id});\n"));
    out.push_str(&format!("\n    /** 按主键更新 {} */\n", name));
    out.push_str(&format!("    int updateById({name} {name});\n"));
    out.push_str(&format!("\n    /** 按主键删除 {} */\n", name));
    out.push_str(&format!("    int deleteById(Serializable {id});\n"));
    out.push_str(&format!("\n    /** 按主键批量删除 {} */\n", name));
    out.push_str("    int deleteBatchIds(Collection<?> idList);\n");
    out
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
    let mut out = String::new();
    out.push_str("import com.baomidou.mybatisplus.annotation.IdType;\n");
    out.push_str("import com.baomidou.mybatisplus.annotation.TableId;\n");
    out.push_str("import com.baomidou.mybatisplus.annotation.TableName;\n");
    if !settings.logic_delete.is_empty() && columns.iter().any(|c| c.name == settings.logic_delete)
    {
        out.push_str("import com.baomidou.mybatisplus.annotation.TableLogic;\n");
    }
    if columns
        .iter()
        .any(|c| c.data_type.to_ascii_lowercase().contains("date"))
    {
        out.push_str("import java.time.LocalDateTime;\n");
    }
    if columns
        .iter()
        .any(|c| c.data_type.to_ascii_lowercase().contains("decimal"))
    {
        out.push_str("import java.math.BigDecimal;\n");
    }
    if settings.lombok {
        out.push_str("import lombok.Data;\n");
    }
    out.push('\n');
    out
}

fn entity_annotations(table: &str, settings: &GenSettings) -> String {
    let mut out = String::new();
    if settings.comments {
        out.push_str("/**\n * 数据表 ");
        out.push_str(table);
        out.push_str(" 对应的实体。\n");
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
    if ty.contains("bigint") {
        "Long"
    } else if ty.contains("int") || ty.contains("smallint") || ty.contains("tinyint") {
        "Integer"
    } else if ty.contains("decimal") || ty.contains("numeric") || ty.contains("money") {
        "BigDecimal"
    } else if ty.contains("date") || ty.contains("time") {
        "LocalDateTime"
    } else if ty.contains("bool") || ty.contains("bit") {
        "Boolean"
    } else if ty.contains("double") || ty.contains("float") || ty.contains("real") {
        "Double"
    } else {
        "String"
    }
}

pub fn write_new(project: &Project, path: &str, text: &str) -> Result<(), Error> {
    if project.exists(path)? {
        return Err(Error::Invalid(format!("文件已存在：{path}")));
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
    let package_path = settings.base_package.replace('.', "/");
    let paths = [
        (
            "entity",
            format!("src/main/java/{package_path}/entity/{class_name}.java"),
        ),
        (
            "mapper",
            format!("src/main/java/{package_path}/mapper/{class_name}Mapper.java"),
        ),
        (
            "xml",
            format!(
                "{}/{class_name}.xml",
                settings.mapper_dir.trim_end_matches('/')
            ),
        ),
        (
            "service",
            format!("src/main/java/{package_path}/service/{class_name}Service.java"),
        ),
        (
            "serviceImpl",
            format!("src/main/java/{package_path}/service/impl/{class_name}ServiceImpl.java"),
        ),
        (
            "controller",
            format!("src/main/java/{package_path}/controller/{class_name}Controller.java"),
        ),
    ];

    let mut values = base_values(&class_name, settings);
    values.insert("table".into(), table.to_owned());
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
        return Err(Error::Invalid(format!("文件已存在：{}", existing.path)));
    }
    for file in &files {
        write_new(project, &file.path, &file.content)?;
    }
    Ok(files.into_iter().map(|file| file.path).collect())
}

/// 从上下文取 Mapper 并补齐 XML。
pub fn generate_statement_command(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper 接口".into()))?;
    let doc = editor.document()?;
    let java =
        parse_java(&doc.text).ok_or_else(|| Error::Invalid("当前文件不是 Java 类型".into()))?;
    if !java.is_mapper() {
        return Err(Error::Invalid("当前文件不是 Mapper 接口".into()));
    }
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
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
        .ok_or_else(|| Error::Invalid("光标不在 Mapper 方法内".into()))?;
    let entity = java
        .base_mapper_entity
        .as_deref()
        .and_then(|name| crate::project::find_java_by_name(&project, name))
        .map(|(_, t)| t);
    let xml_path = ensure_mapper_xml(&project, &editor.path(), &java)?;
    let text = project.read_file(&xml_path)?;
    if crate::xml::parse_mapper(&text)
        .and_then(|x| x.statement(&method.name).map(|_| ()))
        .is_some()
    {
        host::open_location(&xml_path, 0, 0)?;
        return Ok(format!("语句已存在：{}", method.name));
    }
    let snippet = statement_snippet(&java, method, entity.as_ref());
    add_statement(&project, &xml_path, &snippet)?;
    host::open_location(&xml_path, 0, 0)?;
    Ok(format!("已生成语句：{}", method.name))
}

pub fn generate_param_command(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper 接口".into()))?;
    let doc = editor.document()?;
    let java =
        parse_java(&doc.text).ok_or_else(|| Error::Invalid("当前文件不是 Java 类型".into()))?;
    let selections = editor.selections()?;
    let byte = selections
        .first()
        .and_then(|r| crate::text::byte_at(&doc.text, r.start))
        .unwrap_or(0);
    let method = java
        .methods
        .iter()
        .find(|m| byte >= m.start && byte <= m.end)
        .ok_or_else(|| Error::Invalid("光标不在方法内".into()))?;
    let edits = param_edits(&doc.text, method);
    if edits.is_empty() {
        return Ok("所有参数都已有 @Param".into());
    }
    editor.apply_edits(doc.version, &edits)?;
    Ok(format!("已为 {} 个参数生成 @Param", edits.len()))
}

pub fn generate_crud_command(ctx: &Invocation) -> Result<String, Error> {
    let editor = ctx
        .editor()
        .ok_or_else(|| Error::Invalid("请先打开 Mapper 接口".into()))?;
    let doc = editor.document()?;
    let java =
        parse_java(&doc.text).ok_or_else(|| Error::Invalid("当前文件不是 Java 类型".into()))?;
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid("没有打开的项目".into()))?;
    let entity_name = java
        .base_mapper_entity
        .clone()
        .ok_or_else(|| Error::Invalid("Mapper 未继承 BaseMapper<T>".into()))?;
    let entity = crate::project::entity_for_mapper(&project, &java)
        .ok_or_else(|| Error::Invalid(format!("找不到实体 {entity_name}")))?;
    let insert_at = java.body_end;
    let text = crud_methods(&entity);
    editor.apply_edits(
        doc.version,
        &[TextEdit {
            range: crate::text::range(&doc.text, insert_at, insert_at),
            text,
        }],
    )?;
    Ok("已生成 MyBatis-Plus CRUD 方法".into())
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
        .unwrap()
        .expect("应返回编辑或新建文件");
        assert!(path.ends_with("DemoMapper.xml"));
        let edits = edits.expect("已有 XML 时应返回插入编辑而不是重写文件");
        assert_eq!(edits.len(), 1);
        assert!(
            edits[0].text.contains("<delete id=\"deleteById\""),
            "{}",
            edits[0].text
        );
        assert!(edits[0].text.contains("DELETE FROM"));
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
        .unwrap()
        .expect("应创建 XML");
        assert!(edits.is_none(), "新建 XML 时内容已写入，不应返回编辑");
        let text = project.read_file(&path).unwrap();
        assert!(text.contains("namespace=\"example.OrderMapper\""));
        assert!(text.contains("id=\"selectById\""));
    }
}
