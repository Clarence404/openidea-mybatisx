//! 从一张表生成整套文件：放在哪、叫什么、写进去。
use crate::codegen::entity::{
    base_values, ensure_own_entity, entity_values, merge_entity, own_entity,
};
use crate::codegen::method_name::mapping::{Column, Mapping};
use crate::codegen::settings::GenSettings;
use crate::codegen::statement::{apply_edits, change_file, result_map_block};
use crate::codegen::table::{Table, entity_class_name, table_columns};
use crate::codegen::templates;
use crate::project::java_files::JavaFile;
use crate::syntax::java::{JavaType, parse_java};
use crate::syntax::xml::parse_mapper;
use openidea_plugin::{Error, Project, TextEdit};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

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
pub struct Place {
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
pub fn same_named(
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
pub fn entity_place(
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
pub fn module_of_package(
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
pub fn relocate(text: &str, from: &str, to: &str) -> String {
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
pub fn resource_dir(dir: &str) -> String {
    let dir = dir.trim().replace('\\', "/");
    match dir.trim_matches('/') {
        "" => "src/main/resources/mapper".into(),
        dir => dir.to_owned(),
    }
}

/// 接口现有的 XML；有语法错误、但看得出属于它的也算。
pub fn mapper_xml_of(project: &Project, mapper: &JavaType) -> Option<String> {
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

/// Mapper XML 的内容：自带 resultMap 和全列片段，按方法名生成 SQL 时会用到。
pub fn xml_body(table: &Table, mapping: &Mapping) -> String {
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

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
