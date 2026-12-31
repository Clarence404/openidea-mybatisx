//! 实体的属性和表的列怎么对应：看注解、XML 的 resultMap 和命名习惯。
use crate::codegen::method_name::insert::imports_for;
use crate::codegen::method_name::sql::jdbc_type;
use crate::project::java_files::find_java_from;
use crate::project::mappers::{extends_plus, table_of};
use crate::syntax::java::{Annotation, JavaType};
use crate::syntax::java::{base_type, is_scalar};
use crate::syntax::text::{camel_to_snake, capitalize, mask_java};
use crate::syntax::xml::{attribute, tags};
use openidea_plugin::Project;

/// 实体的一个可映射字段。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub property: String,
    /// 列名，不带引号。
    pub column: String,
    /// 实体里写成 `` `desc` `` 时的原文：列名是保留字，SQL 里少了引号就是语法错误。
    pub quoted: Option<String>,
    pub ty: String,
    /// `@TableField(typeHandler = …)` 的全限定名。
    pub type_handler: Option<String>,
}

impl Column {
    pub fn tip(&self) -> String {
        capitalize(&self.property)
    }

    pub fn sql(&self) -> String {
        self.quoted.clone().unwrap_or_else(|| self.column.clone())
    }

    pub fn placeholder(&self, param: &str) -> String {
        let mut out = format!("#{{{param}");
        if let Some(jdbc) = jdbc_type(&self.ty) {
            out.push_str(&format!(",jdbcType={jdbc}"));
        }
        if let Some(handler) = &self.type_handler {
            out.push_str(&format!(",typeHandler={handler}"));
        }
        out.push('}');
        out
    }
}

/// `@TableLogic` 字段。MyBatis-Plus 只处理自己的方法，手写和生成的 SQL 要自己带上条件。
#[derive(Clone, Debug, PartialEq)]
pub struct Logic {
    pub property: String,
    /// 没删除的行满足的条件，接在列名后面：`= 0`、`is null`。
    pub kept: String,
    /// 删除时写入的值。
    pub deleted: String,
    /// 注解没写值，按 MyBatis-Plus 的默认值算的；项目可能在全局配置里改过。
    pub assumed: bool,
}

/// 生成一条语句需要的映射信息。
#[derive(Clone, Debug, Default)]
pub struct Mapping {
    pub entity: String,
    pub entity_fqn: String,
    /// SQL 里的写法，可能带 schema 和引号；`@TableName` 里是常量、看不出表名时为空。
    pub table: String,
    pub columns: Vec<Column>,
    /// 不对应列的属性：`exist = false`、transient、静态字段，以及 [`keep_columns`] 去掉的。
    pub skipped: Vec<String>,
    /// 用 MyBatis-Plus：不是列的字段都有标记，其余的都是列。
    pub plus: bool,
    /// `@TableId` 标的主键属性；没有时按 `id`。
    pub key: Option<String>,
    pub result_map: Option<String>,
    /// XML 里已有的全列 `<sql>` 片段 id。
    pub column_list: Option<String>,
    pub logic: Option<Logic>,
    /// 实体和父类的 import，用来补 BigDecimal 之类的字段类型。
    pub entity_imports: Vec<String>,
    /// 实体和父类所在的包：同包的类型在实体里不用 import，在 Mapper 里要。
    pub entity_packages: Vec<String>,
    /// 实体里声明的内部类型（多是枚举）的全限定名。
    pub nested_types: Vec<String>,
}

/// 注解参数里的一个字符串。写的是常量、拼接之类看不出值的，返回 `Err`。
pub fn text_arg(annotation: &Annotation, name: &str) -> Result<Option<String>, ()> {
    let Some(value) = annotation.arg(name).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.extend(chars.next()),
            '"' => return Err(()),
            _ => out.push(ch),
        }
    }
    if !annotation.args.contains(&format!("\"{value}\"")) {
        return Err(());
    }
    Ok(Some(out.trim().to_owned()).filter(|value| !value.is_empty()))
}

/// 去掉列名、表名两边的引号；本来没有引号时返回 `None`。
pub fn unquoted(name: &str) -> Option<&str> {
    [('`', '`'), ('"', '"'), ('[', ']')]
        .into_iter()
        .find_map(|(open, close)| name.strip_prefix(open)?.strip_suffix(close))
        .filter(|name| !name.is_empty())
}

/// 不含 schema 和引号的表名，用来比较。
pub fn bare_table(name: &str) -> &str {
    let last = name.rsplit('.').next().unwrap_or(name).trim();
    unquoted(last).unwrap_or(last)
}

/// `@TableName` 或 JPA `@Table` 写明的表名，带上 schema。注解里是常量时返回 `Err`。
pub fn declared_table(java: &JavaType) -> Result<Option<String>, ()> {
    for (annotation, name) in [("TableName", "value"), ("Table", "name")] {
        let Some(annotation) = java.annotations.iter().find(|a| a.name == annotation) else {
            continue;
        };
        if let Some(table) = text_arg(annotation, name)? {
            return Ok(Some(match text_arg(annotation, "schema")? {
                Some(schema) => format!("{schema}.{table}"),
                None => table,
            }));
        }
    }
    Ok(None)
}

/// MyBatis-Plus 由属性名、类名推出的列名和表名：首字母以外的每个大写字母前都加下划线。
/// 和 `camel_to_snake` 的差别在连续大写：`planAQty` 是 `plan_a_qty`。
pub fn plus_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (at, ch) in name.char_indices() {
        if ch.is_uppercase() && at > 0 {
            out.push('_');
        }
        out.extend(ch.to_lowercase());
    }
    out
}

pub fn uses_plus(java: &JavaType) -> bool {
    java.imports
        .iter()
        .any(|i| i.starts_with("com.baomidou.mybatisplus."))
}

/// 字段不对应列：静态、transient 或 `exist = false`。
pub fn is_skipped(text: &str, field: &crate::syntax::java::Field) -> bool {
    let head = &text[field.start..field.name_start];
    let modifier = |word: &str| head.split_whitespace().any(|w| w == word);
    modifier("static")
        || modifier("transient")
        || field.annotation("Transient").is_some()
        || field
            .annotation("TableField")
            .is_some_and(|a| a.arg("exist") == Some("false"))
}

pub fn columns_of(text: &str, java: &JavaType, plus: bool) -> Vec<Column> {
    java.fields
        .iter()
        .filter(|f| !is_skipped(text, f))
        .map(|f| {
            let written = ["TableId", "TableField", "Column"]
                .iter()
                .filter_map(|a| f.annotation(a))
                .find_map(annotated_column);
            let quoted = written.clone().filter(|name| unquoted(name).is_some());
            let column = match &written {
                Some(name) => unquoted(name).unwrap_or(name).to_owned(),
                None if plus => plus_name(&f.name),
                None => camel_to_snake(&f.name),
            };
            Column {
                property: f.name.clone(),
                column,
                quoted,
                ty: f.ty.clone(),
                type_handler: f
                    .annotation("TableField")
                    .and_then(|a| a.arg("typeHandler"))
                    .and_then(|class| class.strip_suffix(".class"))
                    .map(|class| qualified(java, class.trim())),
            }
        })
        .collect()
}

/// 注解里的列名：`@TableField("x")`、`value = "x"` 或 `name = "x"`；`fill = …` 之类不算。
pub fn annotated_column(annotation: &Annotation) -> Option<String> {
    ["value", "name"]
        .iter()
        .find_map(|key| text_arg(annotation, key).ok().flatten())
}

/// 实体里引用的类的全限定名。通配 import 有好几个、分不清时原样返回，
/// MyBatis 启动时会指出这个类找不到。
pub fn qualified(java: &JavaType, class: &str) -> String {
    let suffix = format!(".{class}");
    if class.contains('.') {
        return class.to_owned();
    }
    if let Some(import) = java.imports.iter().find(|i| i.ends_with(&suffix)) {
        return import.clone();
    }
    let mut packages = java
        .imports
        .iter()
        .filter_map(|i| i.strip_suffix(".*"))
        .filter(|package| !package.starts_with("java."));
    match (packages.next(), packages.next()) {
        (Some(_), Some(_)) => class.to_owned(),
        (Some(package), None) => format!("{package}{suffix}"),
        _ if java.package.is_empty() => class.to_owned(),
        _ => format!("{}{suffix}", java.package),
    }
}

/// 类里的 `@TableLogic` 字段。
pub fn logic_of(java: &JavaType) -> Option<Logic> {
    let (field, annotation) = java
        .fields
        .iter()
        .find_map(|f| Some((f, f.annotation("TableLogic")?)))?;
    let value = |name| text_arg(annotation, name).ok().flatten();
    let (kept, deleted) = (value("value"), value("delval"));
    let assumed = kept.is_none() || deleted.is_none();
    // 布尔字段用 0/1 在 PostgreSQL 上是类型错误，写 true/false 两边都认。
    let boolean = base_type(&field.ty).eq_ignore_ascii_case("boolean");
    let defaults = if boolean {
        ["false", "true"]
    } else {
        ["0", "1"]
    };
    // 和 MyBatis-Plus 一样：字符串字段的值加单引号，其他原样写进 SQL。
    let literal = |value: String| match base_type(&field.ty) {
        "String" => format!("'{value}'"),
        _ => value.replace('<', "&lt;"),
    };
    let is_null = |value: &str| value.eq_ignore_ascii_case("null");
    let kept = kept.unwrap_or_else(|| defaults[0].to_owned());
    let deleted = deleted.unwrap_or_else(|| defaults[1].to_owned());
    Some(Logic {
        property: field.name.clone(),
        kept: if is_null(&kept) {
            "is null".into()
        } else {
            format!("= {}", literal(kept))
        },
        deleted: if is_null(&deleted) {
            "null".into()
        } else {
            literal(deleted)
        },
        assumed,
    })
}

/// 列的类型里用到、又是这个类自己声明的内部类型，多是枚举。
pub fn nested_types(text: &str, java: &JavaType) -> Vec<String> {
    let masked = mask_java(text);
    let body = masked.get(java.body_start..java.body_end).unwrap_or("");
    let words: Vec<_> = body
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|w| !w.is_empty())
        .collect();
    words
        .windows(2)
        .filter(|pair| matches!(pair[0], "enum" | "class" | "interface" | "record"))
        .map(|pair| format!("{}.{}", java.fqn, pair[1]))
        .collect()
}

/// resultMap 自己的 `<id>` / `<result>`；`<association>`、`<collection>` 里的属于关联对象，不算。
pub fn own_columns(body: &str) -> Vec<&str> {
    const NESTED: &[&str] = &["association", "collection", "discriminator", "constructor"];
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut rest = body;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let mut quote = None;
        let end = rest
            .find(|c: char| match quote {
                Some(open) => {
                    if c == open {
                        quote = None;
                    }
                    false
                }
                None => {
                    if matches!(c, '"' | '\'') {
                        quote = Some(c);
                    }
                    c == '>'
                }
            })
            .unwrap_or(rest.len());
        let tag = &rest[..end];
        rest = &rest[end..];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if NESTED.contains(&name) {
            if closing {
                depth = depth.saturating_sub(1);
            } else if !tag.ends_with('/') {
                depth += 1;
            }
        } else if depth == 0 && !closing && matches!(name, "id" | "result") {
            out.push(tag);
        }
    }
    out
}

/// 一个 resultMap 写了的 `<id>` / `<result>`。
#[derive(Default)]
pub struct ResultRows<'a> {
    /// 自己的在前，继承来的在后。
    tags: Vec<&'a str>,
    /// 父级在别的文件里，不知道还写了哪些。
    partial: bool,
}

pub fn result_rows<'a>(xml: &'a str, id: &'a str) -> ResultRows<'a> {
    let namespace = tags(xml, "mapper")
        .next()
        .and_then(|(tag, _)| attribute(tag, "namespace"));
    let mut rows = ResultRows::default();
    let mut next = Some(id);
    let mut seen = Vec::new();
    while let Some(id) = next.filter(|id| !seen.contains(id)) {
        seen.push(id);
        let Some((tag, after)) =
            tags(xml, "resultMap").find(|(tag, _)| attribute(tag, "id") == Some(id))
        else {
            rows.partial = true;
            break;
        };
        if !tag.ends_with('/') {
            let body = after.split("</resultMap>").next().unwrap_or("");
            rows.tags.extend(own_columns(body));
        }
        next = attribute(tag, "extends").map(|parent| match parent.rsplit_once('.') {
            Some((of, id)) if namespace == Some(of) => id,
            _ => parent,
        });
    }
    rows
}

/// 列名以 XML 里的 resultMap 为准，返回它写了哪些。
pub fn apply_xml<'a>(mapping: &mut Mapping, xml: &'a str) -> ResultRows<'a> {
    let ids: Vec<_> = tags(xml, "resultMap")
        .filter(|(tag, _)| {
            attribute(tag, "type").is_some_and(|t| {
                t == mapping.entity_fqn || t.rsplit('.').next() == Some(mapping.entity.as_str())
            })
        })
        .filter_map(|(tag, _)| attribute(tag, "id"))
        .collect();
    let base = ids.iter().find(|id| **id == "BaseResultMap");
    let id = base.or(ids.first()).copied();
    let rows = id.map(|id| result_rows(xml, id)).unwrap_or_default();
    mapping.result_map = id.map(str::to_owned);
    // 自己写的盖过继承来的。
    for row in rows.tags.iter().rev() {
        if let (Some(column), Some(property)) =
            (attribute(row, "column"), attribute(row, "property"))
            && let Some(field) = mapping.columns.iter_mut().find(|c| c.property == property)
        {
            // resultMap 里写的是结果集的列名，没有引号；还是同一列时保留实体里带引号的写法。
            if field.quoted.is_none() || !field.column.eq_ignore_ascii_case(column) {
                field.quoted = None;
                field.column = column.to_owned();
            }
            if let Some(handler) = attribute(row, "typeHandler") {
                field.type_handler = Some(handler.to_owned());
            }
        }
    }
    mapping.column_list = tags(xml, "sql")
        .filter_map(|(tag, _)| attribute(tag, "id"))
        .find(|id| {
            matches!(
                id.to_ascii_lowercase().as_str(),
                "base_column_list" | "basecolumnlist"
            )
        })
        .map(str::to_owned);
    rows
}

/// 不用 MyBatis-Plus 的实体里，关联对象、查询条件和列写在一起，没有标记，SQL 里带上它们就执行不了。
///
/// resultMap 写了的一定算列，没写的不一定不是：和属性同名的列 MyBatis 会自动对应，常常不写。
/// 写了不到一半的，看不出什么；写了一半以上的，没写的同名字段在这个文件里用到了才算。
pub fn keep_columns(project: &Project, mapping: &mut Mapping, xml: &str, rows: &ResultRows) {
    let listed = |column: &Column| {
        let mut tags = rows.tags.iter();
        tags.any(|tag| attribute(tag, "property") == Some(&column.property))
    };
    let used = |name: &str| {
        let mut words = xml.split(|c: char| !c.is_alphanumeric() && c != '_');
        words.any(|word| word.eq_ignore_ascii_case(name))
    };
    let all = std::mem::take(&mut mapping.columns);
    let mut kept = all.clone();
    kept.retain(|column| listed(column) || !is_related(project, mapping, column));
    if !rows.partial && kept.iter().filter(|column| listed(column)).count() * 2 >= kept.len() {
        kept.retain(|column| {
            let same_name = column.column.eq_ignore_ascii_case(&column.property);
            listed(column) || (same_name && used(&column.column))
        });
    }
    let dropped = all.into_iter().map(|column| column.property);
    mapping
        .skipped
        .extend(dropped.filter(|property| !kept.iter().any(|c| c.property == *property)));
    mapping.columns = kept;
}

/// 存不进一列的类型：数组、集合、Map 和项目里的其他类。枚举可以，有 typeHandler 的都可以。
pub fn is_related(project: &Project, mapping: &Mapping, column: &Column) -> bool {
    let ty = column.ty.trim();
    let base = base_type(ty);
    if column.type_handler.is_some() {
        return false;
    }
    if ty.ends_with(']') {
        return !matches!(base, "byte" | "Byte");
    }
    if ty.contains('<') || matches!(base, "List" | "Set" | "Map" | "Collection") {
        return true;
    }
    let is_object = |fqn: &String| {
        // 分不清来自哪个通配 import 的，不去找。
        !fqn.ends_with('*')
            && find_java_from(project, fqn, None).is_some_and(|(_, java)| java.kind != "enum")
    };
    !is_scalar(base) && imports_for(project, base, mapping).iter().any(is_object)
}

/// 由 Mapper 找实体：先看 `BaseMapper<T>`，再看 XML 的 resultMap。
pub fn mapping_for(project: &Project, java: &JavaType, xml: Option<&str>) -> Option<Mapping> {
    let name = java.base_mapper_entity.clone().or_else(|| {
        let mut maps: Vec<_> = tags(xml?, "resultMap")
            .filter_map(|(tag, _)| Some((attribute(tag, "id")?, attribute(tag, "type")?)))
            .collect();
        maps.sort_by_key(|(id, _)| *id != "BaseResultMap");
        maps.first().map(|(_, ty)| (*ty).to_owned())
    })?;
    let mut mapping = entity_mapping_from(project, &name, Some(java))?;
    let xml = xml.unwrap_or("");
    let rows = apply_xml(&mut mapping, xml);
    if !mapping.plus {
        keep_columns(project, &mut mapping, xml, &rows);
    }
    Some(mapping)
}

/// 实体自身的映射：表名、字段（含父类里的 id、createTime 等公共字段）。
pub fn entity_mapping(project: &Project, name: &str) -> Option<Mapping> {
    entity_mapping_from(project, name, None)
}

/// 同上，`from` 是引用实体的类型：同名实体按它的 import 和包区分。
pub fn entity_mapping_from(
    project: &Project,
    name: &str,
    from: Option<&JavaType>,
) -> Option<Mapping> {
    let (path, entity) = find_java_from(project, name, from)?;
    let text = project.read_file(&path).ok()?;
    let plus = uses_plus(&entity) || from.is_some_and(|java| extends_plus(project, java));
    Some(mapping_of(project, &text, entity, plus))
}

/// 由实体源码得到映射，会去找它的父类。`plus`：列名按 MyBatis-Plus 的规则推。
pub fn mapping_of(project: &Project, text: &str, entity: JavaType, plus: bool) -> Mapping {
    let table = match declared_table(&entity) {
        Ok(Some(table)) => table,
        Ok(None) if plus => plus_name(&entity.name),
        Ok(None) => table_of(&entity, ""),
        Err(()) => String::new(),
    };
    let mut mapping = Mapping {
        entity: entity.name.clone(),
        entity_fqn: entity.fqn.clone(),
        table,
        plus,
        ..Mapping::default()
    };
    add_fields(&mut mapping, text, &entity, plus);
    let mut child = entity;
    for _ in 0..3 {
        let Some((path, java)) = child
            .superclass
            .as_deref()
            .and_then(|parent| find_java_from(project, parent, Some(&child)))
        else {
            break;
        };
        let Ok(text) = project.read_file(&path) else {
            break;
        };
        add_fields(&mut mapping, &text, &java, plus);
        child = java;
    }
    mapping
}

/// 加上一个类自己的字段；子类先加，同名的以子类为准。
pub fn add_fields(mapping: &mut Mapping, text: &str, java: &JavaType, plus: bool) {
    for column in columns_of(text, java, plus) {
        if !mapping
            .columns
            .iter()
            .any(|c| c.property == column.property)
            && !mapping.skipped.contains(&column.property)
        {
            mapping.columns.push(column);
        }
    }
    let skipped = java.fields.iter().filter(|f| is_skipped(text, f));
    mapping.skipped.extend(skipped.map(|f| f.name.clone()));
    mapping.key = mapping.key.take().or_else(|| key_of(java));
    mapping.logic = mapping.logic.take().or_else(|| logic_of(java));
    mapping.entity_imports.extend(java.imports.iter().cloned());
    mapping.entity_packages.push(java.package.clone());
    mapping.nested_types.extend(nested_types(text, java));
}

pub fn key_of(java: &JavaType) -> Option<String> {
    java.fields
        .iter()
        .find(|f| f.annotation("TableId").is_some())
        .map(|f| f.name.clone())
}
