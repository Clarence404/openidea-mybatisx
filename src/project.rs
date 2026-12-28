//! 项目级 MyBatis 关联：Mapper 接口与 XML 的互相查找、实体属性解析。
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use openidea_plugin::{
    ConnectedDataSource, Error, Location, PluginDataSource, Project, TextMatch, TextQuery,
};

use crate::java::{JavaType, Method, named_like_mapper, parse_java};
use crate::xml::{MapperXml, ObjectScope, XmlNode, parse_mapper};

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
        Some(crate::text::line_of(&self.xml_text, stmt.start))
    }
}

/// 工程里的一个数据源，以及它此刻是否连着。
#[derive(Clone, Debug)]
pub struct SourceChoice {
    pub source: ConnectedDataSource,
    pub connected: bool,
}

/// 工程的数据源：连接过的，再加上项目配置文件（`application-dev.yml` 等）里写着、还没连接过的。
///
/// 只列出来，连不连由用户点。
pub fn data_source_choices(project: &Project) -> Vec<SourceChoice> {
    let mut out = registered_sources(project);
    let targets = plugin_source_ids(
        &project
            .read_file(".openidea/data-sources.toml")
            .unwrap_or_default(),
    );
    for (target, source) in crate::sql_run::config_sources(project) {
        let choice = SourceChoice {
            source,
            connected: false,
        };
        match out.iter_mut().find(|c| c.source.name == choice.source.name) {
            None => out.push(choice),
            // 连着的是配置改动前的服务器：换成新的，要用户重新连接，不能把查询发到旧的上。
            Some(old) => {
                if targets
                    .get(&old.source.source_id)
                    .is_some_and(|connected| *connected != target)
                {
                    *old = choice;
                }
            }
        }
    }
    out
}

/// `.openidea/data-sources.toml` 里每个数据源自己的字段。
fn source_tables(text: &str) -> impl Iterator<Item = BTreeMap<String, String>> {
    text.split("[[data-source]]").skip(1).map(|table| {
        // 后面的 `[data-source.options]` 是子表，字段不能混进来。
        let own = table.split("\n[").next().unwrap_or("");
        own.lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.trim().to_owned(), toml_string(value.trim())))
            .collect()
    })
}

/// 插件自己建的数据源：宿主的 id 对应插件给的 id。
fn plugin_source_ids(text: &str) -> BTreeMap<String, String> {
    source_tables(text)
        .filter_map(|mut table| Some((table.remove("id")?, table.remove("pluginSourceId")?)))
        .collect()
}

/// 插件按 `source` 建的数据源现在连着时，它在宿主里的 id。
///
/// 用户可以在 IDE 里改它的地址，插件给的 id 不会变，所以地址也要比：弹窗里显示哪个库，就只能用哪个库。
pub fn live_source(project: &Project, source: &PluginDataSource) -> Result<Option<String>, Error> {
    let port = source.port.map(|port| port.to_string());
    let target = [
        ("pluginSourceId", Some(source.id.as_str())),
        ("host", source.host.as_deref().or(Some("localhost"))),
        ("port", port.as_deref()),
        ("database", source.database.as_deref()),
        ("url", source.url.as_deref()),
    ];
    let same = |table: &BTreeMap<String, String>| {
        target.iter().all(|(key, value)| {
            let written = table.get(*key).map_or("", String::as_str);
            written == value.unwrap_or("")
        })
    };
    let text = project
        .read_file(".openidea/data-sources.toml")
        .unwrap_or_default();
    let id = source_tables(&text).find(same);
    let Some(id) = id.and_then(|mut table| table.remove("id")) else {
        return Ok(None);
    };
    let connected = project.connected_data_sources()?;
    Ok(connected
        .iter()
        .any(|source| source.source_id == id)
        .then_some(id))
}

/// 已连接的在前，再加上 `.openidea` 里登记了但还没连接的。
///
/// 配置文件不含密码。没连接的读不了表结构，由页面提示用户连接，这里不自动连。
fn registered_sources(project: &Project) -> Vec<SourceChoice> {
    let mut out: Vec<_> = project
        .connected_data_sources()
        .unwrap_or_default()
        .into_iter()
        .map(|source| SourceChoice {
            source,
            connected: true,
        })
        .collect();
    let text = project
        .read_file(".openidea/data-sources.toml")
        .unwrap_or_default();
    for source in parse_data_sources(&text) {
        if !out.iter().any(|c| c.source.source_id == source.source_id) {
            out.push(SourceChoice {
                source,
                connected: false,
            });
        }
    }
    out
}

/// 已经连接、可以直接读表结构的数据源。
pub fn connected_data_sources(project: &Project) -> Vec<ConnectedDataSource> {
    registered_sources(project)
        .into_iter()
        .filter(|choice| choice.connected)
        .map(|choice| choice.source)
        .collect()
}

fn parse_data_sources(text: &str) -> Vec<ConnectedDataSource> {
    let mut sources = Vec::new();
    let mut current = ConnectedDataSource::default();
    for line in text.lines() {
        let line = line.trim();
        if line == "[[data-source]]" {
            push_source(&mut sources, std::mem::take(&mut current));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = toml_string(value.trim());
        match key.trim() {
            "id" => current.source_id = value,
            "name" => current.name = value,
            "driver" => current.driver = value,
            "database" => current.database = (!value.is_empty()).then_some(value),
            _ => {}
        }
    }
    push_source(&mut sources, current);
    sources
}

fn push_source(sources: &mut Vec<ConnectedDataSource>, source: ConnectedDataSource) {
    // 自定义 JDBC（例如达梦）不在宿主数据库 API 的支持范围内，避免给出必然失败的选项。
    if !source.source_id.is_empty()
        && matches!(
            source.driver.to_ascii_lowercase().as_str(),
            "mysql"
                | "mariadb"
                | "postgres"
                | "postgresql"
                | "oracle"
                | "sqlserver"
                | "clickhouse"
                | "sqlite"
        )
    {
        sources.push(source);
    }
}

fn toml_string(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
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
    let mut found: Vec<_> = project
        .search_text(&query, 10_000)
        .map(|found| found.matches)
        .unwrap_or_default();
    found.sort_by(|a, b| a.location.path.cmp(&b.location.path));
    let root = project.root().unwrap_or_default();
    let mut out = MapperXmls::default();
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

/// 项目里的相对路径；不在项目里时原样返回。
pub fn relative_path(path: &str, root: &str) -> String {
    let path = path.replace('\\', "/");
    let root = root.replace('\\', "/");
    let inside = path
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|rest| rest.strip_prefix('/'));
    match inside {
        Some(rest) if !root.is_empty() && !rest.is_empty() => rest.to_owned(),
        _ => path,
    }
}

/// 编译输出里的文件是源文件的副本。项目自己可以放在叫 `build` 的目录下，所以只看项目内的路径。
pub(crate) fn is_build_output(root: &str, path: &str) -> bool {
    let inside = path.strip_prefix(root).unwrap_or(path);
    ["/target/", "/build/resources/", "/build/classes/"]
        .iter()
        .any(|dir| inside.contains(dir))
}

/// 按 namespace 找 Mapper 接口。
pub fn find_java_by_namespace(project: &Project, namespace: &str) -> Option<(String, String)> {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let paths = project.find_files(&format!("**/{simple}.java"), 100).ok()?;
    for path in paths {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        if let Some(ty) = parse_java(&text)
            && ty.fqn == namespace
        {
            return Some((path, text));
        }
    }
    None
}

/// 按类名找 Java 类型。同名的类可能有好几个：带包名的按包名，否则按引用它的 `from` 的 import、
/// 同包、通配 import 依次判断；都没有线索、又有好几个时分不清是哪个，返回 `None`。
pub fn find_java_from(
    project: &Project,
    name: &str,
    from: Option<&JavaType>,
) -> Option<(String, JavaType)> {
    let simple = name.rsplit('.').next().unwrap_or(name);
    let suffix = format!(".{simple}");
    // 明确写了是哪个包的，项目里没有就是没有，不能拿同名的顶替。
    let exact = if name.contains('.') {
        Some(name)
    } else {
        from.and_then(|java| java.imports.iter().find(|i| i.ends_with(&suffix)))
            .map(String::as_str)
    };
    let paths = project.find_files(&format!("**/{simple}.java"), 100).ok()?;
    let mut best: Option<(u8, String, JavaType)> = None;
    let mut ambiguous = false;
    for path in paths {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        let Some(ty) = parse_java(&text).filter(|ty| ty.name == simple) else {
            continue;
        };
        let rank = match (exact, from) {
            (Some(exact), _) if ty.fqn == exact => 0,
            (Some(_), _) => continue,
            (None, Some(from)) if from.package == ty.package => 0,
            (None, Some(from))
                if from
                    .imports
                    .iter()
                    .any(|i| i.strip_suffix(".*") == Some(ty.package.as_str())) =>
            {
                1
            }
            // 测试代码里的同名类不影响正式代码。
            _ if path.contains("/src/test/") => 3,
            _ => 2,
        };
        if rank == 0 {
            return Some((path, ty));
        }
        match &best {
            Some((found, ..)) if rank > *found => {}
            // 几个模块里包名也相同的是同一个类。
            Some((found, _, other)) if rank == *found => ambiguous |= other.fqn != ty.fqn,
            _ => {
                ambiguous = false;
                best = Some((rank, path, ty));
            }
        }
    }
    best.filter(|_| !ambiguous).map(|(_, path, ty)| (path, ty))
}

/// 一个 Java 文件和它里面的类型。
#[derive(Clone, Debug)]
pub struct JavaFile {
    pub path: String,
    pub text: String,
    pub java: JavaType,
}

impl JavaFile {
    /// 同 [`find_java_from`]，连原文一起读出来。
    pub fn find(project: &Project, name: &str, from: Option<&JavaType>) -> Option<Self> {
        let (path, java) = find_java_from(project, name, from)?;
        let text = project.read_file(&path).ok()?;
        Some(Self { path, text, java })
    }

    pub fn of_namespace(project: &Project, namespace: &str) -> Option<Self> {
        let (path, text) = find_java_by_namespace(project, namespace)?;
        let java = parse_java(&text)?;
        Some(Self { path, text, java })
    }

    pub fn location(&self, start: usize, end: usize) -> Location {
        Location {
            path: self.path.clone(),
            range: crate::text::range(&self.text, start, end),
        }
    }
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

/// 实体的一个属性：字段，或只有 getter 时的 getter。
pub struct Property {
    /// 声明它的类，可能是父类。
    pub owner: JavaFile,
    pub ty: String,
    pub start: usize,
    pub end: usize,
}

/// 按名字找属性，也找父类里的（`BaseEntity` 的 id、createTime）。
pub fn find_property(project: &Project, owner: JavaFile, name: &str) -> Option<Property> {
    let mut owner = owner;
    for _ in 0..5 {
        if let Some(field) = owner.java.fields.iter().find(|f| f.name == name) {
            let (ty, start, end) = (field.ty.clone(), field.name_start, field.name_end);
            return Some(Property {
                owner,
                ty,
                start,
                end,
            });
        }
        // 属性名首字母大写后拼 `get` / `is`，与 JavaBean 命名一致。
        let capitalized = crate::text::capitalize(name);
        let getter = owner.java.methods.iter().find(|m| {
            ["get", "is"]
                .iter()
                .any(|prefix| m.name.strip_prefix(prefix) == Some(capitalized.as_str()))
        });
        if let Some(method) = getter {
            let ty = method.return_type.clone();
            let (start, end) = (method.name_start, method.name_end);
            return Some(Property {
                owner,
                ty,
                start,
                end,
            });
        }
        let parent = owner.java.superclass.as_deref()?;
        owner = JavaFile::find(project, parent, Some(&owner.java))?;
    }
    None
}

/// `<resultMap>` 里光标所在那层对象的类。
pub fn object_at(
    project: &Project,
    scopes: &[ObjectScope],
    mapper: Option<&JavaType>,
) -> Option<JavaFile> {
    let mut current: Option<JavaFile> = None;
    for scope in scopes {
        current = match (scope.ty, scope.property) {
            // 按包注册的别名就是类名，不分大小写，常写成 `type="user"`。
            (Some(ty), _) => JavaFile::find(project, ty, mapper)
                .or_else(|| JavaFile::find(project, &crate::text::capitalize(ty), mapper)),
            // 没写类型时 MyBatis 也是按属性的类型来。
            (None, Some(name)) => {
                let property = find_property(project, current?, name)?;
                JavaFile::find(
                    project,
                    element_type(&property.ty),
                    Some(&property.owner.java),
                )
            }
            (None, None) => current,
        };
    }
    current
}

/// `List<User>`、`User[]` 的元素类型，保留包名；不是集合时就是类型自己。
fn element_type(ty: &str) -> &str {
    match (base_type(ty), ty.split_once('<')) {
        ("List" | "Set" | "Collection" | "ArrayList" | "HashSet" | "LinkedList", Some((_, of))) => {
            type_name(of.trim().trim_end_matches('>'))
        }
        _ => type_name(ty),
    }
}

/// 短名可能重名：用 package 校验全限定名，保留全部项目内候选交给宿主选择。
pub fn class_locations(project: &Project, name: &str, xml_path: &str) -> Vec<Location> {
    let short = name.rsplit('.').next().unwrap_or(name);
    if short.is_empty() {
        return Vec::new();
    }
    // 优先借助宿主的符号索引收窄候选，避免每次定义查询扫描全部 Java 文件。
    let mut paths: Vec<String> = project
        .symbols(short, 100)
        .unwrap_or_default()
        .into_iter()
        .filter(|symbol| {
            symbol.name == short
                && matches!(
                    symbol.kind.as_str(),
                    "class" | "interface" | "enum" | "record"
                )
        })
        .map(|symbol| symbol.location.path)
        .collect();
    paths.extend(
        project
            .find_files(&format!("**/{short}.java"), 100)
            .unwrap_or_default(),
    );
    paths.sort();
    paths.dedup();
    paths.sort_by_key(|path| {
        let xml_dir = xml_path.rsplit_once('/').map_or("", |(dir, _)| dir);
        (!path.starts_with(xml_dir), path.len())
    });
    paths
        .into_iter()
        .filter_map(|path| {
            let source = project.read_file(&path).ok()?;
            let java = parse_java(&source)?;
            if java.name != short || (name.contains('.') && java.fqn != name) {
                return None;
            }
            Some(Location {
                path,
                range: crate::text::range(&source, java.name_start, java.name_end),
            })
        })
        .collect()
}

/// 找 Mapper 对应的 XML：先按接口名，再按 namespace 校验。有好几个时见 [`find_xmls`]。
pub fn find_xml(project: &Project, java: &JavaType) -> (Option<String>, Option<MapperXml>) {
    // 定义跳转只有 50ms 软超时：同名文件查宿主的文件索引就有，通常不用全文搜索。
    let mut named = same_named_xmls(project, &java.fqn);
    if !named.files.is_empty() {
        let file = named.files.swap_remove(0);
        return (Some(file.path), Some(file.xml));
    }
    let mut fallback = None;
    for path in xml_candidates(project, java) {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        let Some(xml) = parse_mapper(&text) else {
            continue;
        };
        if xml.namespace.as_deref() == Some(java.fqn.as_str()) {
            return (Some(path), Some(xml));
        }
        fallback = fallback.or(Some(xml));
    }
    (None, fallback)
}

/// 一个 Mapper XML。
#[derive(Debug)]
pub struct XmlFile {
    pub path: String,
    pub text: String,
    pub xml: MapperXml,
}

impl XmlFile {
    pub fn location(&self, start: usize, end: usize) -> Location {
        Location {
            path: self.path.clone(),
            range: crate::text::range(&self.text, start, end),
        }
    }
}

/// 同一个 namespace 的 XML。
#[derive(Debug, Default)]
pub struct XmlFiles {
    pub files: Vec<XmlFile>,
    /// 有属于它的文件读不出来（多半正在编辑），或搜索没做完；这时不能说「没有」。
    pub incomplete: bool,
}

impl XmlFiles {
    fn read(project: &Project, namespace: &str, mut paths: Vec<String>) -> Self {
        paths.sort();
        paths.dedup();
        let root = project.root().unwrap_or_default();
        let mut out = Self::default();
        for path in paths {
            if is_build_output(&root, &path) {
                continue;
            }
            let Ok(text) = project.read_file(&path) else {
                continue;
            };
            match parse_mapper(&text) {
                Some(xml) if xml.namespace.as_deref() == Some(namespace) => {
                    out.files.push(XmlFile { path, text, xml });
                }
                None if text.contains("<mapper") && text.contains(namespace) => {
                    out.incomplete = true;
                }
                _ => {}
            }
        }
        out
    }

    /// 带这个 id 的标签；同一个 id 可以按 `databaseId` 写几份。
    pub fn with_id<'a>(
        &'a self,
        kind: crate::xml::RefKind,
        id: &'a str,
    ) -> impl Iterator<Item = (&'a XmlFile, &'a XmlNode)> {
        self.files.iter().flat_map(move |file| {
            let nodes = file.xml.targets(kind).iter();
            nodes
                .filter(move |node| node.attr_value("id") == Some(id))
                .map(move |node| (file, node))
        })
    }

    fn has_statement(&self, id: &str) -> bool {
        self.files.iter().any(|f| f.xml.statement(id).is_some())
    }
}

/// 和接口同名的 XML。只查宿主的文件索引，不搜索文件内容，可以在每次编辑时用。
pub fn same_named_xmls(project: &Project, namespace: &str) -> XmlFiles {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let paths = project
        .find_files(&format!("**/{simple}.xml"), 20)
        .unwrap_or_default();
    XmlFiles::read(project, namespace, paths)
}

/// 一个 namespace 的全部 XML：自动生成的、手写的、按数据库分的可以各有一个，MyBatis 会合在一起。
pub fn find_xmls(project: &Project, namespace: &str) -> XmlFiles {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let mut paths = project
        .find_files(&format!("**/{simple}.xml"), 20)
        .unwrap_or_default();
    let found = cached_search(project, namespace, &["*.xml"]);
    paths.extend(found.iter().flatten().map(|hit| hit.location.path.clone()));
    let mut out = XmlFiles::read(project, namespace, paths);
    out.incomplete |= found.is_err();
    out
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

/// 全文搜索，按磁盘上的变化缓存：检查和代码操作在每次编辑、每次移动光标时都会来问。
/// 文件内容仍要重新读，这里只记哪些文件里有。
pub fn cached_search(
    project: &Project,
    pattern: &str,
    include: &[&str],
) -> Result<Vec<TextMatch>, Error> {
    type Found = HashMap<(String, String), Vec<TextMatch>>;
    thread_local! {
        /// 项目根路径 + generation + 搜索结果。
        static CACHE: RefCell<(String, u64, Found)> = RefCell::default();
    }
    let version = project.root().ok().zip(project.generation().ok());
    let key = (pattern.to_owned(), include.join(","));
    let cached = version.as_ref().and_then(|(root, generation)| {
        CACHE.with_borrow_mut(|(cached_root, cached_generation, found)| {
            if (&*cached_root, &*cached_generation) != (root, generation) {
                found.clear();
                (*cached_root, *cached_generation) = (root.clone(), *generation);
            }
            found.get(&key).cloned()
        })
    });
    if let Some(cached) = cached {
        return Ok(cached);
    }
    let query = TextQuery {
        pattern: pattern.to_owned(),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: include.iter().map(|&glob| glob.to_owned()).collect(),
        exclude: vec![],
    };
    let found = project.search_text(&query, 1_000)?.matches;
    if version.is_some() {
        CACHE.with_borrow_mut(|(.., cache)| cache.insert(key, found.clone()));
    }
    Ok(found)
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
fn parents_of(project: &Project, java: &JavaType) -> MapperMethods {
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

fn is_mybatis_plus(java: &JavaType) -> bool {
    let import = java.imports.iter().find(|i| i.ends_with(".BaseMapper"));
    import.is_none_or(|i| i.starts_with("com.baomidou."))
}

/// 在 XML 里可以重写的 MyBatis-Plus 内置方法。
const BASE_MAPPER_METHODS: &[&str] = &[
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

/// 候选的 Mapper XML 路径：优先索引搜 namespace，其次按接口名找同名文件。
pub(crate) fn xml_candidates(project: &Project, java: &JavaType) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 宿主索引里直接搜 namespace，命中即文件路径。
    let query = TextQuery {
        pattern: format!("\"{}\"", java.fqn),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: vec!["*.xml".into()],
        exclude: vec![],
    };
    if let Ok(found) = project.search_text(&query, 20) {
        for m in found.matches {
            out.push(m.location.path);
        }
    }
    // 同名的 XML 也可能是目标（namespace 写法不同或索引未收录）。
    if let Ok(paths) = project.find_files(&format!("**/{}.xml", java.name), 20) {
        out.extend(paths);
    }
    out.sort();
    out.dedup();
    out
}

/// 扫描项目中的 Mapper 接口（用于工具窗口）。
pub fn scan_mappers(project: &Project, all: &MapperXmls, limit: u32) -> Vec<MapperFile> {
    let mut paths = project
        .find_files("**/*Mapper.java", limit)
        .unwrap_or_default();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        if let Some(mapper) = load_mapper(project, &path, all) {
            out.push(mapper);
        }
    }
    out
}

/// 项目里的一个类；名字和包名直接取自路径，不逐个读文件。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClassFile {
    pub name: String,
    pub fqn: String,
    path: String,
}

/// 项目里的全部 Java 类。
///
/// 结果按项目 generation 缓存：补全在编辑路径上，不能每次都遍历全部 Java 文件。
fn class_files(project: &Project) -> Rc<Vec<ClassFile>> {
    /// 项目根路径 + generation + 类；路径必须参与键，不同项目的 generation 会重复。
    type Cache = Option<(String, u64, Rc<Vec<ClassFile>>)>;
    thread_local!(static CACHE: RefCell<Cache> = const { RefCell::new(None) });
    let generation = project.generation().unwrap_or(0);
    let root = project.root().unwrap_or_default();
    let cached = CACHE.with_borrow(|cache| {
        let (cached_root, cached_generation, classes) = cache.as_ref()?;
        (*cached_root == root && *cached_generation == generation).then(|| classes.clone())
    });
    if let Some(cached) = cached {
        return cached;
    }
    let mut classes = BTreeSet::new();
    for path in project.find_files("**/*.java", 20_000).unwrap_or_default() {
        let path = path.replace('\\', "/");
        let Some(file) = path.strip_suffix(".java") else {
            continue;
        };
        if file.contains("/src/test/") {
            continue;
        }
        let name = file.rsplit('/').next().unwrap_or(file).to_owned();
        let fqn = file
            .split_once("src/main/java/")
            .map_or_else(|| name.clone(), |(_, rest)| rest.replace('/', "."));
        classes.insert(ClassFile { name, fqn, path });
    }
    let classes = Rc::new(classes.into_iter().collect::<Vec<_>>());
    CACHE.set(Some((root, generation, classes.clone())));
    classes
}

/// 名字里有 `typed` 的类，最可能的在前，最多 200 个。
///
/// `package` 是已经写了的包名，`mapper` 表示要的是 Mapper 接口。名字先全名、再开头、再中间；
/// 一样像时先给和 XML 同名的（`UserMapper.xml` 的 `User`），重名的类先给离 XML 最近的。
pub fn classes_like(
    project: &Project,
    xml_path: &str,
    package: &str,
    typed: &str,
    mapper: bool,
) -> Vec<ClassFile> {
    let classes = class_files(project);
    let typed = typed.to_lowercase();
    let xml_name = xml_path.rsplit('/').next().unwrap_or(xml_path);
    let mut found: Vec<_> = classes
        .iter()
        .filter_map(|class| {
            let at = class.name.to_lowercase().find(&typed)?;
            let rank = (
                !class.fqn.starts_with(package),
                mapper && !named_like_mapper(&class.fqn),
                at > 0,
                class.name.len() > typed.len(),
                !xml_name.starts_with(&class.name),
            );
            Some((rank, class))
        })
        .collect();
    let near = |class: &ClassFile| {
        let dirs = class.path.split('/').zip(xml_path.split('/'));
        dirs.take_while(|(a, b)| a == b).count()
    };
    found.sort_by(|(rank_a, a), (rank_b, b)| {
        (rank_a, &a.name)
            .cmp(&(rank_b, &b.name))
            .then_with(|| near(b).cmp(&near(a)))
    });
    // 几个模块里可以有全名也一样的类。
    let mut seen = BTreeSet::new();
    found
        .into_iter()
        .filter(|(_, class)| seen.insert(&class.fqn))
        .take(200)
        .map(|(_, class)| class.clone())
        .collect()
}

/// `#{}` 里的表达式指向的参数或属性；`mapper` 是声明 `method` 的文件。
pub fn resolve_property(
    project: &Project,
    mapper: &JavaFile,
    method: &Method,
    expr: &str,
) -> Option<Location> {
    let expr = expr.trim();
    if expr.is_empty() || matches!(expr, "_parameter" | "value" | "parameter") {
        return None;
    }
    // `ids[0]` 是 ids 的一个元素。
    let mut parts = expr.split('.').map(|part| {
        let name = part.split('[').next().unwrap_or(part);
        name.trim()
    });
    let head = parts.next()?;
    let mut rest: Vec<&str> = parts.collect();
    let named = method
        .params
        .iter()
        .find(|p| p.binding() == head)
        .or_else(|| method.params.iter().find(|p| p.name == head));
    let param = match (named, method.only_param()) {
        (Some(param), _) => param,
        (None, Some(param)) => {
            rest.insert(0, head);
            param
        }
        (None, None) => return None,
    };
    let itself = || Some(mapper.location(param.name_start, param.name_end));
    let Some((last, path)) = rest.split_last() else {
        return itself();
    };
    let ty = element_type(&param.ty);
    if is_scalar(base_type(ty)) || base_type(ty) == "Object" {
        // 唯一的简单参数写什么名字都行。
        return if named.is_none() { itself() } else { None };
    }
    let Some(mut owner) = JavaFile::find(project, ty, Some(&mapper.java)) else {
        return if named.is_none() { itself() } else { None };
    };
    for part in path {
        let property = find_property(project, owner, part)?;
        owner = JavaFile::find(
            project,
            element_type(&property.ty),
            Some(&property.owner.java),
        )?;
    }
    let found = find_property(project, owner, last)?;
    Some(found.owner.location(found.start, found.end))
}

/// 去掉 `final`、泛型参数和数组括号，保留包名。
pub fn type_name(ty: &str) -> &str {
    let ty = ty.trim();
    let ty = ty.strip_prefix("final ").unwrap_or(ty);
    ty.split(['<', '[']).next().unwrap_or(ty).trim()
}

pub fn base_type(ty: &str) -> &str {
    let name = type_name(ty);
    name.rsplit('.').next().unwrap_or(name).trim()
}

pub fn is_scalar(ty: &str) -> bool {
    matches!(
        ty,
        "String"
            | "Integer"
            | "int"
            | "Long"
            | "long"
            | "Short"
            | "short"
            | "Byte"
            | "byte"
            | "Double"
            | "double"
            | "Float"
            | "float"
            | "Boolean"
            | "boolean"
            | "BigDecimal"
            | "Date"
            | "LocalDate"
            | "LocalDateTime"
            | "LocalTime"
            | "Timestamp"
            | "Character"
            | "char"
    )
}

/// 实体对应表名：优先 @TableName，否则按类名转下划线。
pub fn table_of(entity: &JavaType, prefix: &str) -> String {
    if let Some(name) = entity.table_name() {
        return name;
    }
    let name = crate::text::camel_to_snake(&entity.name);
    for p in prefix.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(rest) = name.strip_prefix(p) {
            return rest.to_owned();
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::parse_data_sources;

    #[test]
    fn parses_data_sources_driver_case_insensitively() {
        let toml = concat!(
            "[[data-source]]\n",
            "id = \"s1\"\n",
            "name = \"mssql-dev\"\n",
            "driver = \"sqlServer\"\n",
            "database = \"app\"\n",
        );
        let sources = parse_data_sources(toml);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_id, "s1");
        assert_eq!(sources[0].driver, "sqlServer");
    }
}

#[cfg(test)]
mod path_tests {
    use super::relative_path;
    use super::{mapper_entity_package, parse_java};

    /// 宿主改开着的文件时不收绝对路径，搜索结果给的正是绝对路径。
    #[test]
    fn paths_in_the_project_become_relative() {
        let root = "C:\\work\\shop";
        assert_eq!(relative_path("C:/work/shop/src/A.xml", root), "src/A.xml");
        assert_eq!(
            relative_path("C:\\work\\shop\\src\\A.xml", "C:/work/shop/"),
            "src/A.xml"
        );
        assert_eq!(relative_path("src/A.xml", root), "src/A.xml");
        assert_eq!(
            relative_path("C:/work/shop2/A.xml", root),
            "C:/work/shop2/A.xml"
        );
    }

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
