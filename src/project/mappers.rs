//! 一个 Mapper：接口、它的 XML 和从父接口来的方法。
use crate::project::java_files::JavaFile;
use crate::project::paths::is_build_output;
use crate::project::xml_files::find_xmls;
use crate::project::xml_files::same_named_xmls;
use crate::syntax::java::{JavaType, Method, parse_java};
use crate::syntax::xml::{MapperXml, parse_mapper};
use openidea_plugin::{Project, TextQuery};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct MapperFile {
    pub java_path: String,
    /// Java 原文，用于把解析得到的字节偏移转换成页面需要的行列。
    pub java_text: String,
    pub java: JavaType,
    pub xml_path: Option<String>,
    pub xml: Option<MapperXml>,
    /// XML 原文，用于把语句偏移换算成行号。
    #[allow(dead_code)]
    pub xml_text: String,
    /// 同一 namespace 的其他 XML 里的语句。
    other_statements: BTreeSet<String>,
}

impl MapperFile {
    /// 接口的任何一个 XML 里有这条语句。
    #[allow(dead_code)]
    pub fn has_statement(&self, id: &str) -> bool {
        self.xml_path.is_some()
            && self
                .xml
                .as_ref()
                .is_some_and(|xml| xml.statement(id).is_some())
            || self.other_statements.contains(id)
    }

    /// 语句在 XML 中的行号。
    #[allow(dead_code)]
    pub fn statement_line(&self, id: &str) -> Option<u32> {
        let xml = self.xml.as_ref()?;
        let stmt = xml.statement(id)?;
        Some(crate::syntax::text::line_of(&self.xml_text, stmt.start))
    }
}

/// 读取一个 Mapper 接口及其 XML。
pub fn load_mapper(project: &Project, java_path: &str, all: &MapperXmls) -> Option<MapperFile> {
    let java_text = project.read_file(java_path).ok()?;
    let java = parse_java(&java_text)?;
    if !java.is_mapper() {
        return None;
    }
    let paths = all
        .by_namespace
        .get(&java.fqn)
        .map_or(&[][..], Vec::as_slice);
    let linked = paths.first();
    // namespace 写错时按同名文件找，供检查提示；此时不算关联上。
    // 那个 namespace 有自己的接口时没有写错，只是别的模块或包里也有同名的 Mapper。
    let path = linked.or_else(|| {
        let suffix = format!("/{}.xml", java.name);
        let has_interface = |namespace: &str| {
            let file = format!("**/{}.java", namespace.replace('.', "/"));
            project
                .find_files(&file, 1)
                .is_ok_and(|found| !found.is_empty())
        };
        all.by_namespace.iter().find_map(|(namespace, paths)| {
            let path = paths.iter().find(|p| p.ends_with(&suffix))?;
            (!has_interface(namespace)).then_some(path)
        })
    });
    let other_statements = paths
        .iter()
        .skip(1)
        .filter_map(|path| parse_mapper(&project.read_file(path).ok()?))
        .flat_map(|xml| xml.statements)
        .filter_map(|statement| statement.attr_value("id").map(str::to_owned))
        .collect();
    let xml_text = path
        .and_then(|p| project.read_file(p).ok())
        .unwrap_or_default();
    let xml = parse_mapper(&xml_text);
    Some(MapperFile {
        java_path: java_path.to_owned(),
        java_text,
        java,
        xml_path: linked.filter(|_| xml.is_some()).cloned(),
        xml,
        xml_text,
        other_statements,
    })
}

/// 项目里全部 Mapper XML。一次搜索得到：逐个 Mapper 去搜，几百个就会超过 5 秒被宿主中断。
#[derive(Debug, Default)]
pub struct MapperXmls {
    /// namespace → 文件；自动生成的、手写的、按数据库分的可以各有一个。
    pub by_namespace: BTreeMap<String, Vec<String>>,
    /// 搜索到了宿主的上限，后面还有。
    pub incomplete: bool,
}

pub fn mapper_xmls(project: &Project) -> MapperXmls {
    let query = TextQuery {
        pattern: r#"namespace\s*=\s*["'][\w.$]+["']"#.into(),
        regex: true,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.xml".into()],
        exclude: vec![],
    };
    let (mut found, incomplete) = project
        .search_text(&query, 10_000)
        .map(|found| (found.matches, found.limit_hit))
        .unwrap_or_default();
    found.sort_by(|a, b| a.location.path.cmp(&b.location.path));
    let root = project.root().unwrap_or_default();
    let mut out = MapperXmls {
        incomplete,
        ..Default::default()
    };
    for hit in found {
        let path = hit.location.path;
        // `<cache-ref namespace="…">` 指的是别的 Mapper；构建产物是源文件的副本。
        if hit.line.contains("cache-ref") || is_build_output(&root, &path) {
            continue;
        }
        let namespace = hit
            .line
            .split("namespace")
            .nth(1)
            .and_then(|rest| rest.split(['"', '\'']).nth(1));
        if let Some(namespace) = namespace {
            let paths = out.by_namespace.entry(namespace.to_owned()).or_default();
            if paths.last() != Some(&path) {
                paths.push(path);
            }
        }
    }
    out
}

/// Mapper 对应的实体，源码里怎么写就怎么返回：`BaseMapper<实体>`；不用 MyBatis-Plus 时，
/// 看 import 里和接口同名的类（`SysConfigMapper` 的 `SysConfig`）。
pub fn mapper_entity(java: &JavaType) -> Option<&str> {
    if let Some(entity) = &java.base_mapper_entity {
        // `BaseMapperX<T> extends BaseMapper<T>` 是公共父接口。
        return Some(entity.as_str()).filter(|entity| entity.len() > 1);
    }
    let name = ["Mapper", "Dao", "DAO", "Repository"]
        .iter()
        .find_map(|suffix| java.name.strip_suffix(suffix))
        .filter(|name| !name.is_empty())?;
    let imports = java.imports.iter().map(String::as_str);
    imports
        .into_iter()
        .find(|import| import.rsplit('.').next() == Some(name))
}

/// 实体所在的包，生成代码时沿用。有好几个通配 import 时看不出来自哪个。
pub fn mapper_entity_package(java: &JavaType) -> Option<String> {
    const LIBRARIES: [&str; 6] = [
        "java.",
        "javax.",
        "jakarta.",
        "org.apache.",
        "org.springframework.",
        "com.baomidou.",
    ];
    let entity = mapper_entity(java)?;
    if let Some((package, _)) = entity.rsplit_once('.') {
        return Some(package.to_owned());
    }
    let suffix = format!(".{entity}");
    if let Some(package) = java.imports.iter().find_map(|i| i.strip_suffix(&suffix)) {
        return Some(package.to_owned());
    }
    let mut wildcards = java
        .imports
        .iter()
        .filter_map(|import| import.strip_suffix(".*"))
        .filter(|package| !LIBRARIES.iter().any(|library| package.starts_with(library)));
    match (wildcards.next(), wildcards.next()) {
        (None, _) => Some(java.package.clone()),
        (Some(package), None) => Some(package.to_owned()),
        _ => None,
    }
}

/// `ids` 里确实没有 XML 语句的。
pub fn missing_statements<'a>(
    project: &Project,
    namespace: &str,
    ids: impl Iterator<Item = &'a str>,
) -> Vec<&'a str> {
    let named = same_named_xmls(project, namespace);
    let mut missing: Vec<_> = ids.filter(|id| !named.has_statement(id)).collect();
    // 同名文件里都有时，不用搜索整个项目。
    if !missing.is_empty() {
        let all = find_xmls(project, namespace);
        missing.retain(|id| !all.incomplete && !all.has_statement(id));
    }
    missing
}

/// 接口自己和它在项目里的父接口。
pub struct MapperMethods {
    /// 第一个是接口自己。
    pub files: Vec<JavaFile>,
    /// 继承了 MyBatis-Plus 的 `BaseMapper`。
    base_mapper: bool,
    /// 有父接口不在项目里，不知道它有哪些方法。
    incomplete: bool,
}

impl MapperMethods {
    pub fn of(project: &Project, mapper: JavaFile) -> Self {
        let mut out = Self {
            files: vec![mapper],
            base_mapper: false,
            incomplete: false,
        };
        let mut at = 0;
        while at < out.files.len() && at < 16 {
            let java = out.files[at].java.clone();
            for name in &java.supertypes {
                match JavaFile::find(project, name, Some(&java)) {
                    Some(parent) if out.files.iter().any(|f| f.java.fqn == parent.java.fqn) => {}
                    Some(parent) => out.files.push(parent),
                    None if name == "BaseMapper" && is_mybatis_plus(&java) => {
                        out.base_mapper = true;
                    }
                    None => out.incomplete = true,
                }
            }
            at += 1;
        }
        out
    }

    /// 有 SQL 的是抽象方法；同名的 default 方法只是它的重载。
    pub fn find(&self, name: &str) -> Option<(&JavaFile, &Method)> {
        let named = |abstract_only: bool| {
            self.files.iter().find_map(|file| {
                let mut methods = file.java.methods.iter();
                methods
                    .find(|m| m.name == name && (m.is_abstract() || !abstract_only))
                    .map(|method| (file, method))
            })
        };
        named(true).or_else(|| named(false))
    }

    /// 确实没有这个方法；看不全父接口时不下结论。
    pub fn lacks(&self, name: &str) -> bool {
        !self.incomplete && self.find(name).is_none() && !self.is_built_in(name)
    }

    /// 继承了 MyBatis-Plus 的 `BaseMapper`。父接口在依赖包里时看不到它继承了什么，多半也是。
    fn uses_plus(&self) -> bool {
        self.base_mapper || self.incomplete
    }

    /// MyBatis-Plus 提供的方法，接口里也可以重新声明它来加注解。
    pub fn is_built_in(&self, name: &str) -> bool {
        self.uses_plus() && BASE_MAPPER_METHODS.contains(&name)
    }
}

/// 只看继承关系，用不到接口自己的原文。
pub fn parents_of(project: &Project, java: &JavaType) -> MapperMethods {
    let mapper = JavaFile {
        path: String::new(),
        text: String::new(),
        java: java.clone(),
    };
    MapperMethods::of(project, mapper)
}

/// 接口继承了 MyBatis-Plus 的 `BaseMapper<实体>`；不用 MyBatis-Plus 的项目自己写的 `BaseMapper` 不算。
pub fn extends_plus(project: &Project, java: &JavaType) -> bool {
    java.base_mapper_entity.is_some() && parents_of(project, java).uses_plus()
}

/// 接口里要自己写 SQL 的方法：抽象的、没有 SQL 注解，也没有别人提供。
///
/// - MyBatis-Plus 给每个 Mapper 注入内置方法。接口为了加注解重新声明一遍时，再写一条语句反而会顶掉它。
/// - 带类型参数的是公共父接口，SQL 在子接口的 XML 里，或由注入器提供。
pub fn methods_to_write<'a>(project: &Project, java: &'a JavaType) -> Vec<&'a Method> {
    if java.generic {
        return Vec::new();
    }
    let mut methods: Vec<&Method> = java
        .methods
        .iter()
        .filter(|m| m.is_abstract() && !m.has_annotation_sql())
        .collect();
    // 查父接口要读文件，有同名方法时才查。
    if methods
        .iter()
        .any(|m| BASE_MAPPER_METHODS.contains(&m.name.as_str()))
    {
        let parents = parents_of(project, java);
        methods.retain(|m| !parents.is_built_in(&m.name));
    }
    methods
}

pub fn is_mybatis_plus(java: &JavaType) -> bool {
    let import = java.imports.iter().find(|i| i.ends_with(".BaseMapper"));
    import.is_none_or(|i| i.starts_with("com.baomidou."))
}

/// 在 XML 里可以重写的 MyBatis-Plus 内置方法。
pub const BASE_MAPPER_METHODS: &[&str] = &[
    "insert",
    "deleteById",
    "deleteByMap",
    "delete",
    "deleteBatchIds",
    "deleteByIds",
    "updateById",
    "update",
    "selectById",
    "selectBatchIds",
    "selectByIds",
    "selectByMap",
    "selectOne",
    "exists",
    "selectCount",
    "selectList",
    "selectMaps",
    "selectObjs",
    "selectPage",
    "selectMapsPage",
    "insertOrUpdate",
];

/// 实体对应表名：优先 @TableName，否则按类名转下划线。
pub fn table_of(entity: &JavaType, prefix: &str) -> String {
    if let Some(name) = entity.table_name() {
        return name;
    }
    let name = crate::syntax::text::camel_to_snake(&entity.name);
    for p in prefix.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(rest) = name.strip_prefix(p) {
            return rest.to_owned();
        }
    }
    name
}

#[cfg(test)]
mod package_tests {
    use super::mapper_entity_package;
    use crate::syntax::java::parse_java;

    #[test]
    fn the_package_of_an_entity_is_read_from_its_mapper() {
        let package = |imports: &str, declaration: &str| {
            let text =
                format!("package a.sys.mapper;\n{imports}\npublic interface {declaration} {{}}");
            mapper_entity_package(&parse_java(&text).unwrap())
        };
        let plus = "UserMapper extends BaseMapper<User>";
        let some = |package: &str| Some(package.to_owned());
        assert_eq!(
            package("import a.sys.domain.User;", plus),
            some("a.sys.domain")
        );
        assert_eq!(
            package("import java.util.*;\nimport a.sys.po.*;", plus),
            some("a.sys.po")
        );
        // 分不清来自哪一个。
        assert_eq!(
            package("import a.sys.po.*;\nimport a.sys.vo.*;", plus),
            None
        );
        assert_eq!(
            package("import java.util.List;", plus),
            some("a.sys.mapper")
        );
        // 不用 MyBatis-Plus：import 里和接口同名的类。
        let beside_vo = "import a.sys.domain.SysConfig;\nimport a.sys.domain.vo.ConfigVo;";
        assert_eq!(package(beside_vo, "SysConfigMapper"), some("a.sys.domain"));
        assert_eq!(
            package("import a.sys.domain.vo.ConfigVo;", "LogMapper"),
            None
        );
        // 公共父接口的 `T` 不是实体。
        assert_eq!(package("", "BaseMapperX<T> extends BaseMapper<T>"), None);
    }
}
