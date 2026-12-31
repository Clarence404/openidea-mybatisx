//! 代码生成：Mapper XML、SQL 语句、@Param、数据库代码。
use std::collections::{BTreeMap, BTreeSet};

use openidea_plugin::{DatabaseColumn, Error, Invocation, Project, TextEdit, host};
use serde_json::{Value, json};

use crate::project::java_files::{JavaFile, find_java_from};
use crate::project::mappers::MapperMethods;
use crate::project::xml_files::{cached_search, find_xml, find_xmls};
use crate::smartjpa::{Column, Mapping, Target, looks_generable, target};
use crate::syntax::dialect::Dialect;
use crate::syntax::java::{Annotation, JavaType, Method, parse_java};
use crate::syntax::text::{camel_to_snake, snake_to_camel};
use crate::syntax::xml::{RefKind, parse_mapper};
use crate::templates;

#[derive(Clone, Debug)]
pub struct GenSettings {
    /// 生成到哪个模块，相对项目根目录；空为项目根。
    pub module_dir: String,
    pub mapper_dir: String,
    pub base_package: String,
    /// 新实体所在的子包，常见 `entity`、`domain`、`model`。
    pub entity_package: String,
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
            entity_package: "entity".into(),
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
        for (key, package) in [
            ("entityPackage", &mut settings.entity_package),
            ("mapperPackage", &mut settings.mapper_package),
        ] {
            let text = value.get(key).and_then(Value::as_str).unwrap_or("");
            let text = text.trim().trim_matches('.');
            if !text.is_empty() {
                *package = text.to_owned();
            }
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

    /// 模块目录，以 `/` 结尾；根目录是空的。
    fn module(&self) -> String {
        let module = self.module_dir.replace('\\', "/");
        match module.trim_matches('/') {
            "" => String::new(),
            dir => format!("{dir}/"),
        }
    }

    fn sources(&self) -> String {
        format!("{}src/main/java/", self.module())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "moduleDir": self.module_dir,
            "mapperDir": self.mapper_dir,
            "basePackage": self.base_package,
            "entityPackage": self.entity_package,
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
    let body = mapper_xml_body(project, java, &text, mapping);
    project.write_file(&path, &body)?;
    Ok(path)
}

/// 没找到接口的 XML，不等于没有：可能有语法错误，或 namespace 对不上。这时不能生成新的。
fn ensure_no_unusable_xml(project: &Project, java: &JavaType, path: &str) -> Result<(), Error> {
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

fn result_map_block(mapping: &Mapping, keys: &[String]) -> String {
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

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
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
    let generated = mapping
        .and_then(|m| crate::smartjpa::generate_for(project, java_text, java, method, m).ok());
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
    let mapping = crate::smartjpa::mapping_for(project, java, Some(&text));
    let java_text = project.read_file(java_path).unwrap_or_default();
    let snippet = statement_snippet(project, java, &java_text, method, mapping.as_ref());
    let edit = crate::smartjpa::append_statement(&text, &path, &snippet)?;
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

fn apply_edits(text: &str, edits: &[TextEdit]) -> String {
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
    use crate::smartjpa::{PARAM, add_imports, is_taken};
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

/// 要生成代码的表。
pub struct Table {
    pub name: String,
    /// 不在连接默认的 schema 里时才有，要写进 `@TableName`。
    pub schema: Option<String>,
    pub dialect: Dialect,
    pub comment: Option<String>,
    pub columns: Vec<DatabaseColumn>,
    pub key_type: KeyType,
}

/// `@TableId` 的 `type` 写什么。
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyType {
    /// 数据库和项目都没说，按列的类型猜。
    #[default]
    Guess,
    /// 不写，由 MyBatis-Plus 的全局配置决定。
    Global,
    /// `IdType` 里的一个名字。
    Named(String),
}

impl Table {
    pub fn read(
        project: &Project,
        source_id: &str,
        schema: &str,
        table: &str,
    ) -> Result<Self, Error> {
        let info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
            source_id: source_id.to_owned(),
            catalog: None,
            schema: schema.to_owned(),
            table: table.to_owned(),
        })?;
        let source = crate::config::sources::connected_data_sources(project)
            .into_iter()
            .find(|source| source.source_id == source_id)
            .unwrap_or_default();
        let dialect = Dialect::of(&source.driver);
        // MySQL 和 ClickHouse 的 schema 就是库；和连接的库相同时不写，换环境时库名常常不同。
        // Oracle 的 schema 是用户名，宿主没有告诉登录用户是谁，不写。
        let default = match dialect {
            Dialect::MySql | Dialect::ClickHouse => source.database.as_deref(),
            _ => dialect.default_schema(),
        };
        let other = default
            .filter(|default| !schema.is_empty() && !default.eq_ignore_ascii_case(schema))
            .map(|_| schema.to_owned());
        let mut table = Self {
            name: table.to_owned(),
            schema: other,
            dialect,
            comment: info.comment,
            columns: info.columns,
            key_type: KeyType::Guess,
        };
        table.key_type = table.find_key_type(project, source_id, schema);
        Ok(table)
    }

    /// 主键的值从哪来。数据库说了算，问不到时跟项目里的写法一致。
    fn find_key_type(&self, project: &Project, source_id: &str, schema: &str) -> KeyType {
        let Some(key) = self.key() else {
            return KeyType::Guess;
        };
        let java = self.dialect.java_type(&key.data_type);
        let generated = match java {
            _ if is_sequence(key) => Some(true),
            "java.lang.Long" | "java.lang.Integer" if key.default_value.is_none() => {
                is_generated(project, source_id, schema, self, key)
            }
            "java.lang.Long" | "java.lang.Integer" | "java.lang.String" => Some(false),
            _ => return KeyType::Guess,
        };
        let named = |name: &str| KeyType::Named(name.to_owned());
        if generated == Some(true) {
            return named("AUTO");
        }
        let global = global_id_type(project);
        let is_auto = |ty: &KeyType| match ty {
            KeyType::Named(name) => name == "AUTO",
            KeyType::Global => global.as_deref() == Some("AUTO"),
            KeyType::Guess => false,
        };
        let small = java == "java.lang.Integer";
        let configured = global.is_some().then_some(KeyType::Global);
        let usual = [usual_key_type(project), configured]
            .into_iter()
            .flatten()
            .find(|ty| match ty {
                KeyType::Named(name) if name.contains("UUID") => java == "java.lang.String",
                // 雪花 id 放不进 int。
                _ => !small || is_auto(ty),
            });
        if generated.is_none() {
            return usual.unwrap_or_default();
        }
        // 数据库不生成，写成自增就插不进去。
        match usual {
            Some(usual) if !is_auto(&usual) => usual,
            _ if small => named("INPUT"),
            _ if is_auto(&KeyType::Global) => named("ASSIGN_ID"),
            _ => KeyType::Global,
        }
    }

    /// 能作 `@TableId` 的主键。联合主键没有：MyBatis-Plus 只认一个，标在其中一列上，
    /// `deleteById` 就会删掉这一列相同的所有行。其中有自增列或 `id` 时它自己就是唯一的。
    fn key(&self) -> Option<&DatabaseColumn> {
        let keys: Vec<_> = self.columns.iter().filter(|c| c.primary_key).collect();
        match keys.as_slice() {
            [key] => Some(key),
            keys => keys
                .iter()
                .find(|c| is_sequence(c) || c.name.eq_ignore_ascii_case("id"))
                .copied(),
        }
    }

    fn sql_name(&self) -> String {
        self.dialect
            .quoted(&self.name)
            .unwrap_or_else(|| self.name.clone())
    }
}

/// 默认值取自序列，是 PostgreSQL 的自增列。
fn is_sequence(column: &DatabaseColumn) -> bool {
    column
        .default_value
        .as_deref()
        .is_some_and(|value| value.to_ascii_lowercase().contains("nextval("))
}

/// 数据库自己给这个主键赋值吗。宿主给的列信息里没有这一项，要另外查一次系统表；
/// 没有 `database.query` 权限、查询失败都返回 `None`。
fn is_generated(
    project: &Project,
    source_id: &str,
    schema: &str,
    table: &Table,
    key: &DatabaseColumn,
) -> Option<bool> {
    let flag = match table.dialect {
        Dialect::MySql => "CASE WHEN EXTRA LIKE '%auto_increment%' THEN 1 ELSE 0 END",
        Dialect::Postgres => "CASE WHEN IS_IDENTITY = 'YES' THEN 1 ELSE 0 END",
        Dialect::SqlServer => {
            "COLUMNPROPERTY(OBJECT_ID(QUOTENAME(TABLE_SCHEMA) + '.' + QUOTENAME(TABLE_NAME)), COLUMN_NAME, 'IsIdentity')"
        }
        Dialect::ClickHouse => return Some(false),
        _ => return None,
    };
    let text = |value: &str| {
        let value = value.replace('\'', "''");
        match table.dialect {
            Dialect::MySql => format!("'{}'", value.replace('\\', "\\\\")),
            _ => format!("'{value}'"),
        }
    };
    let sql = format!(
        "SELECT {flag} FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} AND COLUMN_NAME = {}",
        text(schema),
        text(&table.name),
        text(&key.name)
    );
    let found = project
        .database_execute_query(source_id, &sql, Some(1))
        .ok()?;
    match found.rows.first()?.first()?.as_deref()? {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// 项目里的实体给 `@TableId` 写的 `type`，超过一半的才算习惯。
fn usual_key_type(project: &Project) -> Option<KeyType> {
    let mut count = BTreeMap::<KeyType, usize>::new();
    for hit in cached_search(project, "@TableId", &["*.java"]).ok()? {
        let Some((_, rest)) = hit.line.split_once("@TableId") else {
            continue;
        };
        let args = match (rest.trim_start().strip_prefix('('), rest.split_once(')')) {
            (Some(args), Some(_)) => args.split(')').next().unwrap_or(""),
            // 分几行写的，看不出来。
            (Some(_), None) => continue,
            (None, _) => "",
        };
        let annotation = Annotation {
            args: args.to_owned(),
            ..Annotation::default()
        };
        let name = annotation
            .arg("type")
            .and_then(|ty| ty.rsplit('.').next())
            .filter(|name| *name != "NONE");
        let ty = name.map_or(KeyType::Global, |name| KeyType::Named(name.to_owned()));
        *count.entry(ty).or_default() += 1;
    }
    let total: usize = count.values().sum();
    count
        .into_iter()
        .find(|(_, n)| n * 2 > total)
        .map(|(ty, _)| ty)
}

/// 配置文件里的 `mybatis-plus.global-config.db-config.id-type`，转成大写。
fn global_id_type(project: &Project) -> Option<String> {
    const TYPES: &[&str] = &[
        "AUTO",
        "NONE",
        "INPUT",
        "ASSIGN_ID",
        "ASSIGN_UUID",
        "ID_WORKER",
        "ID_WORKER_STR",
        "UUID",
    ];
    ["id-type", "idType"].iter().find_map(|key| {
        let files = ["*.yml", "*.yaml", "*.properties"];
        let found = cached_search(project, key, &files).ok()?;
        found.iter().find_map(|hit| {
            let (before, rest) = hit.line.split_once(key)?;
            let value = rest.trim_start().strip_prefix([':', '='])?;
            let value = value
                .split('#')
                .next()?
                .trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
                .to_uppercase();
            (!before.contains('#') && TYPES.contains(&value.as_str())).then_some(value)
        })
    })
}

/// 主键是不是自增，只看列的类型：没有默认值的整数多半是。
fn is_auto_key(column: &DatabaseColumn, dialect: Dialect) -> bool {
    let integer = matches!(
        dialect.java_type(&column.data_type),
        "java.lang.Long" | "java.lang.Integer"
    );
    is_sequence(column)
        || (integer && column.default_value.is_none() && dialect != Dialect::ClickHouse)
}

fn entity_class_name(table: &str, settings: &GenSettings) -> String {
    let name = strip_prefix(table, &settings.table_prefix);
    let mut class_name = snake_to_camel(&identifier(name), true);
    if !class_name.starts_with(|c: char| c.is_alphabetic()) {
        class_name.insert(0, 'T');
    }
    class_name.push_str(&settings.entity_suffix);
    class_name
}

/// 标识符里不能有的字符当作分隔。
fn identifier(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '$' {
                c
            } else {
                '_'
            }
        })
        .collect();
    name.trim_matches('_').to_owned()
}

/// 列对应的属性名：小写开头，避开关键字，不能以数字开头。
fn property_name(column: &str) -> String {
    let mut name = snake_to_camel(&identifier(column), false);
    // `UserName`、`IDCard` 这样的列名，开头的一串大写都要变成小写。
    let upper = name.chars().take_while(|c| c.is_uppercase()).count();
    let lower = match name.chars().nth(upper) {
        Some(next) if upper > 1 && next.is_lowercase() => upper - 1,
        _ => upper,
    };
    name = name
        .chars()
        .enumerate()
        .map(|(i, c)| if i < lower { c.to_ascii_lowercase() } else { c })
        .collect();
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '$') {
        name.insert(0, '_');
    }
    if name == "_" || KEYWORDS.contains(&name.as_str()) {
        name.push_str(if name == "_" { "column" } else { "_" });
    }
    name
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
];

/// `name` 已经用过时加上序号，如 `userName2`。
fn unused(name: String, used: &mut BTreeSet<String>) -> String {
    let mut out = name.clone();
    let mut n = 2;
    while !used.insert(out.clone()) {
        out = format!("{name}{n}");
        n += 1;
    }
    out
}

/// 放进 Javadoc 的一行文字。`*/` 会结束注释，`\u` 在注释里也会被编译器当成转义。
fn doc_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.replace("*/", "*&#47;").replace("\\u", "&#92;u")
}

fn java_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 生成的代码里怎么写一个类：平时 import 后写短名，短名被类自己或已有的 import 占用时写全限定名。
struct Names<'a> {
    owner: &'a JavaType,
    imports: BTreeSet<String>,
}

impl<'a> Names<'a> {
    fn new(owner: &'a JavaType) -> Self {
        Self {
            owner,
            imports: BTreeSet::new(),
        }
    }

    fn of(&mut self, fqn: &str) -> String {
        let Some((package, simple)) = fqn.rsplit_once('.') else {
            return fqn.to_owned();
        };
        if crate::smartjpa::is_taken(self.owner, fqn) {
            return fqn.to_owned();
        }
        if package != "java.lang" {
            self.imports.insert(fqn.to_owned());
        }
        simple.to_owned()
    }

    fn block(&self) -> String {
        let (jdk, other): (Vec<_>, Vec<_>) =
            self.imports.iter().partition(|i| i.starts_with("java."));
        other
            .iter()
            .chain(&jdk)
            .map(|i| format!("import {i};\n"))
            .collect()
    }
}

const PLUS: &str = "com.baomidou.mybatisplus.annotation";

fn entity_annotations(table: &Table, settings: &GenSettings, names: &mut Names) -> String {
    let mut out = String::new();
    if settings.comments {
        let name = doc_text(&table.name);
        let about = tr!(
            "数据表 {name} 对应的实体。",
            "The entity of the table {name}."
        );
        out.push_str("/**\n");
        if let Some(comment) = comment_of(table.comment.as_deref()) {
            out.push_str(&format!(" * {comment}\n *\n"));
        }
        out.push_str(&format!(" * {about}\n"));
        let keys: Vec<_> = table.columns.iter().filter(|c| c.primary_key).collect();
        if keys.len() > 1 && table.key().is_none() {
            let keys: Vec<_> = keys.iter().map(|c| doc_text(&c.name)).collect();
            let keys = keys.join(", ");
            let note = tr!(
                "联合主键（{keys}），MyBatis-Plus 的 getById、deleteById 等方法不能用。",
                "The primary key is ({keys}), so getById, deleteById and the like of MyBatis-Plus do not work."
            );
            out.push_str(&format!(" * {note}\n"));
        }
        if !settings.author.is_empty() {
            out.push_str(&format!(" *\n * @author {}\n", doc_text(&settings.author)));
        }
        out.push_str(" */\n");
    }
    if settings.lombok {
        out.push_str(&format!("@{}\n", names.of("lombok.Data")));
    }
    let annotation = names.of(&format!("{PLUS}.TableName"));
    let name = java_string(&table.sql_name());
    out.push_str(&match &table.schema {
        Some(schema) => {
            let quoted = table.dialect.quoted(schema);
            let schema = java_string(quoted.as_ref().unwrap_or(schema));
            format!("@{annotation}(value = {name}, schema = {schema})\n")
        }
        None => format!("@{annotation}({name})\n"),
    });
    out
}

fn comment_of(comment: Option<&str>) -> Option<String> {
    comment.map(doc_text).filter(|c| !c.is_empty())
}

/// 一个字段。`key`：标成主键。
fn entity_field(
    table: &Table,
    column: &DatabaseColumn,
    property: &str,
    key: bool,
    settings: &GenSettings,
    names: &mut Names,
) -> String {
    let mut out = String::new();
    if settings.comments
        && let Some(comment) = comment_of(column.comment.as_deref())
    {
        out.push_str(&format!("    /** {comment} */\n"));
    }
    // MyBatis-Plus 由属性名推出的列名和实际不同，或者列名要加引号时，才需要写明。
    let quoted = table.dialect.quoted(&column.name);
    let derived = crate::smartjpa::plus_name(property);
    let written = (quoted.is_some() || !table.dialect.same_name(&derived, &column.name))
        .then(|| java_string(quoted.as_ref().unwrap_or(&column.name)));
    if key {
        let annotation = names.of(&format!("{PLUS}.TableId"));
        let id_type = match &table.key_type {
            KeyType::Guess => is_auto_key(column, table.dialect).then_some("AUTO"),
            KeyType::Global => None,
            KeyType::Named(name) => Some(name.as_str()),
        };
        let id_type =
            id_type.map(|name| format!("type = {}.{name}", names.of(&format!("{PLUS}.IdType"))));
        out.push_str(&match (written, id_type) {
            (None, None) => format!("    @{annotation}\n"),
            (Some(name), None) => format!("    @{annotation}({name})\n"),
            (None, Some(ty)) => format!("    @{annotation}({ty})\n"),
            (Some(name), Some(ty)) => format!("    @{annotation}(value = {name}, {ty})\n"),
        });
    } else if let Some(name) = written {
        let annotation = names.of(&format!("{PLUS}.TableField"));
        out.push_str(&format!("    @{annotation}({name})\n"));
    }
    let logic = settings.logic_delete.trim();
    if !logic.is_empty() && column.name.eq_ignore_ascii_case(logic) {
        out.push_str(&format!(
            "    @{}\n",
            names.of(&format!("{PLUS}.TableLogic"))
        ));
    }
    out.push_str(&format!(
        "    private {} {property};\n\n",
        names.of(table.dialect.java_type(&column.data_type))
    ));
    out
}

/// 字段的 getter 和 setter。类型都是包装类，布尔也用 `getXxx`，和 Lombok 一致：
/// `isDeleted` 的 getter 写成 `isDeleted()`，Jackson 和 MyBatis 会认成属性 `deleted`。
fn accessors(property: &str, ty: &str, getter: bool, setter: bool) -> String {
    // 第二个字母大写（`xAxis`）时首字母不变，否则推回来的属性名是 `XAxis`。
    let suffix = if property.chars().nth(1).is_some_and(char::is_uppercase) {
        property.to_owned()
    } else {
        crate::syntax::text::capitalize(property)
    };
    let mut out = String::new();
    if getter {
        out.push_str(&format!(
            "    public {ty} get{suffix}() {{\n        return {property};\n    }}\n\n"
        ));
    }
    if setter {
        out.push_str(&format!(
            "    public void set{suffix}({ty} {property}) {{\n        this.{property} = {property};\n    }}\n\n"
        ));
    }
    out
}

/// `entity` 是实体的类名；用的是项目里已有的实体时，可以和由表名得来的 `class_name` 不同。
fn base_values(
    class_name: &str,
    entity: &str,
    table: &Table,
    settings: &GenSettings,
) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    values.insert("basePackage".into(), settings.base_package.clone());
    values.insert("entityPackage".into(), settings.entity_package.clone());
    values.insert("mapperPackage".into(), settings.mapper_package.clone());
    values.insert("class".into(), class_name.to_owned());
    values.insert("entity".into(), entity.to_owned());
    values.insert("author".into(), settings.author.clone());
    values.insert("route".into(), camel_to_snake(class_name));
    values.insert("table".into(), table.name.clone());
    values.insert(
        "comment".into(),
        comment_of(table.comment.as_deref()).unwrap_or_default(),
    );
    values.insert("imports".into(), String::new());
    values.insert("annotations".into(), String::new());
    values.insert("fields".into(), String::new());
    values.insert("body".into(), String::new());
    // 没有单一主键的表，`getById` 运行时会报错，不生成接口。
    let id_type = table.key().map(|key| {
        let ty = table.dialect.java_type(&key.data_type);
        // 表 `long` 的实体也叫 Long，这时要写全限定名。
        ty.strip_prefix("java.lang.")
            .filter(|simple| *simple != entity)
            .unwrap_or(ty)
    });
    values.insert("idType".into(), id_type.unwrap_or("Long").into());
    values.insert(
        "getById".into(),
        id_type
            .map(|ty| templates::get_by_id(entity, ty))
            .unwrap_or_default(),
    );
    values
}

/// 前缀不分大小写：Oracle 的表名是大写，设置里常写 `t_`。
fn strip_prefix<'a>(name: &'a str, prefixes: &str) -> &'a str {
    for prefix in prefixes.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if name
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && name.len() > prefix.len()
        {
            return &name[prefix.len()..];
        }
    }
    name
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
    /// 补字段时对已有文件的修改；`content` 是改完的样子。
    pub edits: Vec<TextEdit>,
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

/// 要生成的一个 Java 类型：按包名推出来的位置，或项目里已有的那个。
struct Place {
    path: String,
    /// 按包名推出来的全名，模板渲染后写的就是它。
    expected: String,
    /// 实际的全名。和 `expected` 不同时，别的文件里的引用要跟着改。
    fqn: String,
    /// 已有的源码。
    file: Option<JavaFile>,
}

impl Place {
    /// `package` 里的 `name`；那里已经有文件就读出来。
    fn at(
        project: &Project,
        settings: &GenSettings,
        package: &str,
        name: &str,
    ) -> Result<Self, Error> {
        let package = format!("{}.{package}", settings.base_package);
        let dir = package.replace('.', "/");
        let path = format!("{}{dir}/{name}.java", settings.sources());
        // 路径在项目外时这里就会报错，这时一个文件都还没写。
        let file = if project.exists(&path)? {
            let text = project.read_file(&path)?;
            let java = parse_java(&text).unwrap_or_default();
            Some(JavaFile {
                path: path.clone(),
                text,
                java,
            })
        } else {
            None
        };
        let fqn = format!("{package}.{name}");
        Ok(Self {
            path,
            expected: fqn.clone(),
            fqn,
            file,
        })
    }

    fn moved_to(self, file: JavaFile) -> Self {
        Self {
            path: file.path.clone(),
            fqn: file.java.fqn.clone(),
            file: Some(file),
            ..self
        }
    }

    /// 同 [`Self::at`]。那里没有、但模块的其他包里有同名的（`controller.system`），就用已有的：
    /// 再生成一个，Spring 会因为 bean 重名启动不了。
    fn of(
        project: &Project,
        settings: &GenSettings,
        package: &str,
        name: &str,
    ) -> Result<Self, Error> {
        let place = Self::at(project, settings, package, name)?;
        if place.file.is_some() {
            return Ok(place);
        }
        let mut found = same_named(project, settings, name)?.into_iter();
        Ok(match found.next() {
            Some(file) => place.moved_to(file),
            None => place,
        })
    }
}

/// 模块的源码里叫这个名字的类型，基础包下面的在前。
fn same_named(
    project: &Project,
    settings: &GenSettings,
    name: &str,
) -> Result<Vec<JavaFile>, Error> {
    let root = project.root()?;
    let pattern = format!("{}**/{name}.java", settings.sources());
    let mut found: Vec<_> = project
        .find_files(&pattern, 20)?
        .iter()
        .filter_map(|path| {
            let text = project.read_file(path).ok()?;
            let java = parse_java(&text).filter(|java| java.name == name)?;
            let path = crate::project::paths::relative_path(path, &root);
            Some(JavaFile { path, text, java })
        })
        .collect();
    let base = format!("{}.", settings.base_package);
    found.sort_by_key(|file| (!file.java.fqn.starts_with(&base), file.path.clone()));
    Ok(found)
}

/// 表的实体。先看同名 Mapper 用的是哪个：它可以在别的模块，也可以叫别的名字。
/// 再看默认位置，最后看模块里 `@TableName` 写着这张表的同名类；只是同名的可能是 DTO，不算。
fn entity_place(
    project: &Project,
    settings: &GenSettings,
    table: &Table,
    class_name: &str,
    mapper: &Place,
) -> Result<Place, Error> {
    let package = &settings.entity_package;
    if let Some(mapper) = &mapper.file
        && let Some(name) = crate::project::mappers::mapper_entity(&mapper.java)
        && let Some(mut entity) = JavaFile::find(project, name, Some(&mapper.java))
    {
        ensure_own_entity(&entity.path, &entity.java, table)?;
        entity.path = crate::project::paths::relative_path(&entity.path, &project.root()?);
        let place = Place::at(project, settings, package, &entity.java.name)?;
        return Ok(place.moved_to(entity));
    }
    let place = Place::at(project, settings, package, class_name)?;
    if let Some(file) = &place.file {
        ensure_own_entity(&file.path, &file.java, table)?;
        return Ok(place);
    }
    let own = |file: &JavaFile| own_entity(&file.java, table) == Some(true);
    let mut found = same_named(project, settings, class_name)?.into_iter();
    if let Some(file) = found.find(own) {
        return Ok(place.moved_to(file));
    }
    let package = format!("{}.{package}", settings.base_package);
    let module = module_of_package(project, settings, &package)?;
    Ok(Place {
        path: place.path.replacen(&settings.module(), &module, 1),
        ..place
    })
}

/// 新实体放在哪个模块：实体都在单独的模块里（`xx-api`、`xx-bean`）时跟着放过去，否则和 Mapper 一起。
fn module_of_package(
    project: &Project,
    settings: &GenSettings,
    package: &str,
) -> Result<String, Error> {
    let root = project.root()?;
    let dir = format!("src/main/java/{}/", package.replace('.', "/"));
    let modules: BTreeSet<String> = project
        .find_files(&format!("**/{dir}*.java"), 500)?
        .iter()
        .filter_map(|path| {
            let path = crate::project::paths::relative_path(path, &root);
            let (module, name) = path.split_once(&dir)?;
            (!name.contains('/')).then(|| module.to_owned())
        })
        .collect();
    let own = settings.module();
    let only = modules.first().filter(|_| modules.len() == 1);
    Ok(only.cloned().unwrap_or(own))
}

/// 只渲染不落盘，面板预览和写入共用同一份内容，避免预览与实际生成不一致。
pub fn render_bundle(
    project: &Project,
    table: &Table,
    settings: &GenSettings,
) -> Result<Vec<GeneratedFile>, Error> {
    let class_name = entity_class_name(&table.name, settings);
    let place = |package: &str, suffix: &str| {
        Place::of(project, settings, package, &format!("{class_name}{suffix}"))
    };
    let mapper = place(&settings.mapper_package, "Mapper")?;
    let service = place("service", "Service")?;
    let service_impl = place("service.impl", "ServiceImpl")?;
    let controller = place("controller", "Controller")?;
    let entity = entity_place(project, settings, table, &class_name, &mapper)?;

    let (edits, columns) = match &entity.file {
        Some(file) => merge_entity(project, file, table, settings)?,
        None => (Vec::new(), table_columns(table)),
    };
    let entity_name = entity.fqn.rsplit('.').next().unwrap_or(&class_name);
    let values = base_values(&class_name, entity_name, table, settings);
    let render = |kind: &str, values: &BTreeMap<String, String>| {
        let text = templates::render(&templates::load(kind), values);
        let text = [&entity, &mapper, &service]
            .into_iter()
            .fold(text, |text, place| {
                relocate(&text, &place.expected, &place.fqn)
            });
        templates::resolve_clashes(&text, &entity.fqn)
    };
    let file = |kind, path: &str, status, content| GeneratedFile {
        kind,
        path: path.to_owned(),
        content,
        status,
        edits: Vec::new(),
    };
    let java = |kind, place: &Place| match &place.file {
        Some(existing) => file(kind, &place.path, "existing", existing.text.clone()),
        None => file(kind, &place.path, "new", render(kind, &values)),
    };

    let entity_file = match &entity.file {
        Some(existing) if edits.is_empty() => {
            file("entity", &entity.path, "existing", existing.text.clone())
        }
        Some(existing) => GeneratedFile {
            content: apply_edits(&existing.text, &edits),
            edits,
            ..file("entity", &entity.path, "merge", String::new())
        },
        None => {
            let values = entity_values(table, &class_name, settings);
            let text = templates::render(&templates::load("entity"), &values);
            file("entity", &entity.path, "new", text)
        }
    };
    let interface = JavaType {
        name: format!("{class_name}Mapper"),
        fqn: mapper.fqn.clone(),
        ..JavaType::default()
    };
    // 同一个 namespace 有两份 XML，MyBatis 启动时会报重复。
    let xml = match mapper_xml_of(project, &interface) {
        Some(path) => crate::project::paths::relative_path(&path, &project.root()?),
        None => {
            let dir = resource_dir(&settings.mapper_dir);
            format!("{}{dir}/{class_name}Mapper.xml", settings.module())
        }
    };
    let xml = if project.exists(&xml)? {
        file("xml", &xml, "existing", project.read_file(&xml)?)
    } else {
        let mapping = Mapping {
            entity: entity_name.to_owned(),
            entity_fqn: entity.fqn.clone(),
            columns,
            ..Mapping::default()
        };
        let mut values = values.clone();
        values.insert("body".into(), xml_body(table, &mapping));
        file("xml", &xml, "new", render("xml", &values))
    };
    Ok(vec![
        entity_file,
        java("mapper", &mapper),
        xml,
        java("service", &service),
        java("serviceImpl", &service_impl),
        java("controller", &controller),
    ])
}

/// 把类的全名 `from` 换成 `to`；只是开头相同的（`a.Order` 和 `a.OrderItem`）不动。
fn relocate(text: &str, from: &str, to: &str) -> String {
    if from == to {
        return text.to_owned();
    }
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let after = &rest[at + from.len()..];
        let whole = !rest[..at].ends_with(part)
            && !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
        out.push_str(&rest[..at]);
        out.push_str(if whole { to } else { from });
        rest = after;
    }
    out + rest
}

/// 模块里的目录，写成 `/src/main/resources/mapper` 也算相对路径。
fn resource_dir(dir: &str) -> String {
    let dir = dir.trim().replace('\\', "/");
    match dir.trim_matches('/') {
        "" => "src/main/resources/mapper".into(),
        dir => dir.to_owned(),
    }
}

/// 接口现有的 XML；有语法错误、但看得出属于它的也算。
fn mapper_xml_of(project: &Project, mapper: &JavaType) -> Option<String> {
    crate::project::xml_files::xml_candidates(project, mapper)
        .into_iter()
        .filter(|path| !path.contains("/target/") && !path.contains("/build/"))
        .find(|path| {
            let text = project.read_file(path).unwrap_or_default();
            match parse_mapper(&text) {
                Some(xml) => xml.namespace.as_deref() == Some(mapper.fqn.as_str()),
                None => text.contains(&format!("namespace=\"{}\"", mapper.fqn)),
            }
        })
}

/// 表的各列和推出来的属性名。
fn table_columns(table: &Table) -> Vec<Column> {
    let mut used = BTreeSet::new();
    table
        .columns
        .iter()
        .map(|c| Column {
            property: unused(property_name(&c.name), &mut used),
            column: c.name.clone(),
            ..Column::default()
        })
        .collect()
}

/// 实体模板的变量。
fn entity_values(
    table: &Table,
    class_name: &str,
    settings: &GenSettings,
) -> BTreeMap<String, String> {
    let owner = JavaType {
        name: class_name.to_owned(),
        ..JavaType::default()
    };
    let mut names = Names::new(&owner);
    let key = table.key().map(|key| key.name.as_str());
    let annotations = entity_annotations(table, settings, &mut names);
    let mut fields = String::new();
    let mut methods = String::new();
    for (column, Column { property, .. }) in table.columns.iter().zip(&table_columns(table)) {
        let is_key = key == Some(column.name.as_str());
        fields.push_str(&entity_field(
            table, column, property, is_key, settings, &mut names,
        ));
        if !settings.lombok {
            let ty = names.of(table.dialect.java_type(&column.data_type));
            methods.push_str(&accessors(property, &ty, true, true));
        }
    }
    let mut values = base_values(class_name, class_name, table, settings);
    values.insert("annotations".into(), annotations);
    values.insert("fields".into(), fields + &methods);
    values.insert("imports".into(), names.block());
    values
}

/// Mapper XML 的内容：自带 resultMap 和全列片段，按方法名生成 SQL 时会用到。
fn xml_body(table: &Table, mapping: &Mapping) -> String {
    let is_key = |c: &&Column| {
        let mut keys = table.columns.iter().filter(|column| column.primary_key);
        keys.any(|key| key.name == c.column)
    };
    let keys = mapping.columns.iter().filter(is_key);
    let keys: Vec<_> = keys.map(|c| c.property.clone()).collect();
    let columns: Vec<_> = table
        .columns
        .iter()
        .map(|c| table.dialect.quoted(&c.name).unwrap_or(c.name.clone()))
        .collect();
    format!(
        "{}\n    <sql id=\"Base_Column_List\">\n        {}\n    </sql>\n",
        result_map_block(mapping, &keys),
        columns
            .join(", ")
            .replace('&', "&amp;")
            .replace('<', "&lt;")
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
            write_new(project, &file.path, &file.content)?;
            "created"
        } else if file.kind == "entity" && file.status == "merge" && merge_entity {
            change_file(project, &file.path, &file.edits)?;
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

/// 类用 `@TableName` 声明的是不是这张表；没有声明时是 `None`。
fn own_entity(java: &JavaType, table: &Table) -> Option<bool> {
    let own = crate::smartjpa::declared_table(java).ok()??;
    Some(crate::smartjpa::bare_table(&own).eq_ignore_ascii_case(&table.name))
}

/// 实体属于另一张表时报错：给它加上不存在的列，那张表的查询就全坏了。
fn ensure_own_entity(path: &str, java: &JavaType, table: &Table) -> Result<(), Error> {
    if java.kind != "class" || own_entity(java, table) != Some(false) {
        return Ok(());
    }
    let own = crate::smartjpa::declared_table(java);
    let own = own.ok().flatten().unwrap_or_default();
    Err(Error::Invalid(tr!(
        "{path} 是表 {own} 的实体，不是 {} 的。请换一个实体类后缀、表名前缀或包名；没有修改任何文件",
        "{path} is the entity of the table {own}, not {}. Use another entity suffix, table prefix or package. No file was changed",
        table.name
    )))
}

/// 给已有实体补上缺的字段，只插入，不动用户写的内容；没有要补的，修改是空的。
/// 一起返回表的各列对应的属性，Mapper XML 要用它们：写了实体没有的属性，MyBatis 启动时就报错。
fn merge_entity(
    project: &Project,
    file: &JavaFile,
    table: &Table,
    settings: &GenSettings,
) -> Result<(Vec<TextEdit>, Vec<Column>), Error> {
    use crate::smartjpa::{mapping_of, plus_name};
    let source = file.text.as_str();
    let Some(java) = parse_java(source).filter(|java| java.kind == "class") else {
        return Ok((Vec::new(), table_columns(table)));
    };
    let mapping = mapping_of(project, source, java.clone(), true);
    let loose = |name: &str| name.replace('_', "").to_lowercase();
    // 列对应的已有字段；`exist = false` 的没有字段可以对应，也不用补。
    let covered = |column: &DatabaseColumn| -> Option<Option<&Column>> {
        let property = property_name(&column.name);
        let field = mapping.columns.iter().find(|c| {
            // 没有写明列名的字段，MyBatis 按去掉下划线、不分大小写对应。
            let implicit = c.column == plus_name(&c.property);
            c.column.eq_ignore_ascii_case(&column.name)
                || (implicit
                    && (loose(&c.property) == loose(&column.name) || c.property == property))
        });
        if field.is_some() {
            return Some(field);
        }
        let mut skipped = mapping.skipped.iter();
        skipped
            .any(|skipped| loose(skipped) == loose(&property))
            .then_some(None)
    };
    let mut used: BTreeSet<String> = mapping
        .columns
        .iter()
        .map(|c| c.property.clone())
        .chain(mapping.skipped.iter().cloned())
        .collect();
    // 没有 `@TableId` 时 MyBatis-Plus 把 `id` 当主键。
    let has_key = mapping.key.is_some() || used.contains("id");
    let lombok = |names: &[&str]| {
        java.annotations.iter().any(|a| {
            let simple = a.name.rsplit('.').next().unwrap_or(&a.name);
            names.contains(&simple)
        })
    };
    let getter = !lombok(&["Data", "Getter", "Value"]);
    let setter = !lombok(&["Data", "Setter"]);
    let key = table.key().map(|key| key.name.as_str());
    let mut names = Names::new(&java);
    let mut fields = String::new();
    let mut methods = String::new();
    let mut columns = Vec::new();
    for column in &table.columns {
        let mut named = Column {
            column: column.name.clone(),
            ..Column::default()
        };
        if let Some(field) = covered(column) {
            if let Some(field) = field {
                named.property = field.property.clone();
                named.type_handler = field.type_handler.clone();
                columns.push(named);
            }
            continue;
        }
        let property = unused(property_name(&column.name), &mut used);
        let is_key = !has_key && key == Some(column.name.as_str());
        fields.push_str(&entity_field(
            table, column, &property, is_key, settings, &mut names,
        ));
        let ty = names.of(table.dialect.java_type(&column.data_type));
        methods.push_str(&accessors(&property, &ty, getter, setter));
        named.property = property;
        columns.push(named);
    }
    if fields.is_empty() {
        return Ok((Vec::new(), columns));
    }
    let code = fields + &methods;
    let mut code = code.trim_end().to_owned();
    if source.contains("\n\t") && !source.contains("\n    ") {
        code = code.replace("    ", "\t");
    }
    let at = source[..java.body_end].trim_end().len();
    let before = if at == java.body_start + 1 {
        "\n"
    } else {
        "\n\n"
    };
    // `class A {}` 写在一行时，右括号要换行。
    let after = if source[at..java.body_end].contains('\n') {
        ""
    } else {
        "\n"
    };
    let insert = format!("{before}{code}{after}");
    let mut edits = vec![TextEdit {
        range: crate::syntax::text::range(source, at, at),
        text: crate::smartjpa::with_eol(source, &insert),
    }];
    let wanted: Vec<&str> = names.imports.iter().map(String::as_str).collect();
    edits.extend(crate::smartjpa::add_imports(source, &java, &wanted));
    Ok((edits, columns))
}

/// 从数据库生成一套代码，返回生成的文件列表；已有文件时整体报错，避免半套文件。
pub fn generate_from_table(
    project: &Project,
    table: &Table,
    settings: &GenSettings,
) -> Result<Vec<String>, Error> {
    let files = render_bundle(project, table, settings)?;
    if let Some(existing) = files.iter().find(|file| file.status != "new") {
        return Err(Error::Invalid(tr!(
            "文件已存在：{}",
            "The file already exists: {}",
            existing.path
        )));
    }
    apply_bundle(project, &files, false)?;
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
fn needs_no_statement(project: &Project, mapper: &JavaFile, method: &Method) -> Option<String> {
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
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn table(name: &str, columns: &[DatabaseColumn]) -> Table {
        Table {
            name: name.into(),
            schema: None,
            dialect: Dialect::Postgres,
            comment: None,
            columns: columns.to_vec(),
            key_type: KeyType::Guess,
        }
    }

    #[test]
    fn generates_files_without_overwriting_existing_sources() {
        let mock = MockHost::install();
        let project = mock.invocation().project().unwrap();
        let settings = GenSettings::load();
        let table = table(
            "demo",
            &[DatabaseColumn {
                name: "id".into(),
                data_type: "BIGINT".into(),
                primary_key: true,
                ..Default::default()
            }],
        );
        let paths = generate_from_table(&project, &table, &settings).unwrap();
        assert_eq!(paths.len(), 6);
        assert!(paths.iter().all(|path| project.exists(path).unwrap()));
        assert!(generate_from_table(&project, &table, &settings).is_err());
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
        let files = render_bundle(&project, &table("t_order", &columns), &settings).unwrap();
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
