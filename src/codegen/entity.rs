//! 实体类：生成新的，或把缺的字段补进已有的。
use crate::codegen::method_name::mapping::{Column, mapping_of, plus_name};
use crate::codegen::settings::GenSettings;
use crate::codegen::table::{KeyType, Table, is_auto_key, property_name, table_columns, unused};
use crate::codegen::templates;
use crate::project::java_files::JavaFile;
use crate::syntax::java::{JavaType, parse_java};
use crate::syntax::text::camel_to_snake;
use openidea_plugin::{DatabaseColumn, Error, Project, TextEdit};
use std::collections::{BTreeMap, BTreeSet};

/// 放进 Javadoc 的一行文字。`*/` 会结束注释，`\u` 在注释里也会被编译器当成转义。
pub fn doc_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.replace("*/", "*&#47;").replace("\\u", "&#92;u")
}

pub fn java_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 生成的代码里怎么写一个类：平时 import 后写短名，短名被类自己或已有的 import 占用时写全限定名。
pub struct Names<'a> {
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
        if crate::codegen::method_name::insert::is_taken(self.owner, fqn) {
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

pub const PLUS: &str = "com.baomidou.mybatisplus.annotation";

pub fn entity_annotations(table: &Table, settings: &GenSettings, names: &mut Names) -> String {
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

pub fn comment_of(comment: Option<&str>) -> Option<String> {
    comment.map(doc_text).filter(|c| !c.is_empty())
}

/// 一个字段。`key`：标成主键。
pub fn entity_field(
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
    let derived = crate::codegen::method_name::mapping::plus_name(property);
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
pub fn accessors(property: &str, ty: &str, getter: bool, setter: bool) -> String {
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
pub fn base_values(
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

/// 实体模板的变量。
pub fn entity_values(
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

/// 类用 `@TableName` 声明的是不是这张表；没有声明时是 `None`。
pub fn own_entity(java: &JavaType, table: &Table) -> Option<bool> {
    let own = crate::codegen::method_name::mapping::declared_table(java).ok()??;
    Some(crate::codegen::method_name::mapping::bare_table(&own).eq_ignore_ascii_case(&table.name))
}

/// 实体属于另一张表时报错：给它加上不存在的列，那张表的查询就全坏了。
pub fn ensure_own_entity(path: &str, java: &JavaType, table: &Table) -> Result<(), Error> {
    if java.kind != "class" || own_entity(java, table) != Some(false) {
        return Ok(());
    }
    let own = crate::codegen::method_name::mapping::declared_table(java);
    let own = own.ok().flatten().unwrap_or_default();
    Err(Error::Invalid(tr!(
        "{path} 是表 {own} 的实体，不是 {} 的。请换一个实体类后缀、表名前缀或包名；没有修改任何文件",
        "{path} is the entity of the table {own}, not {}. Use another entity suffix, table prefix or package. No file was changed",
        table.name
    )))
}

/// 给已有实体补上缺的字段，只插入，不动用户写的内容；没有要补的，修改是空的。
/// 一起返回表的各列对应的属性，Mapper XML 要用它们：写了实体没有的属性，MyBatis 启动时就报错。
pub fn merge_entity(
    project: &Project,
    file: &JavaFile,
    table: &Table,
    settings: &GenSettings,
) -> Result<(Vec<TextEdit>, Vec<Column>), Error> {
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
        text: crate::codegen::method_name::insert::with_eol(source, &insert),
    }];
    let wanted: Vec<&str> = names.imports.iter().map(String::as_str).collect();
    edits.extend(crate::codegen::method_name::insert::add_imports(
        source, &java, &wanted,
    ));
    Ok((edits, columns))
}
