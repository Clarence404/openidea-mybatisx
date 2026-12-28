//! 项目级 MyBatis 关联：Mapper 接口与 XML 的互相查找、实体属性解析。
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

use openidea_plugin::{ConnectedDataSource, Location, Project, TextQuery};

use crate::java::{JavaType, Method, Param, parse_java};
use crate::xml::{MapperXml, parse_mapper};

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
}

impl MapperFile {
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

/// 插件自己建的数据源：宿主的 id 对应插件给的 id。
fn plugin_source_ids(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for table in text.split("[[data-source]]").skip(1) {
        // 后面的 `[data-source.options]` 是子表，字段不能混进来。
        let own = table.split("\n[").next().unwrap_or("");
        let field = |name: &str| {
            own.lines()
                .filter_map(|line| line.split_once('='))
                .find(|(key, _)| key.trim() == name)
                .map(|(_, value)| toml_string(value.trim()))
        };
        if let (Some(id), Some(target)) = (field("id"), field("pluginSourceId")) {
            out.insert(id, target);
        }
    }
    out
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
    let linked = all.by_namespace.get(&java.fqn);
    // namespace 写错时按同名文件找，供检查提示；此时不算关联上。
    let path = linked.or_else(|| {
        let suffix = format!("/{}.xml", java.name);
        all.by_namespace.values().find(|p| p.ends_with(&suffix))
    });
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
    })
}

/// 项目里全部 Mapper XML。一次搜索得到：逐个 Mapper 去搜，几百个就会超过 5 秒被宿主中断。
#[derive(Debug, Default)]
pub struct MapperXmls {
    /// namespace → 文件。
    pub by_namespace: BTreeMap<String, String>,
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
    let mut out = MapperXmls::default();
    for hit in found {
        let path = hit.location.path;
        // `<cache-ref namespace="…">` 指的是别的 Mapper；构建产物是源文件的副本。
        if hit.line.contains("cache-ref") || path.contains("/target/") || path.contains("/build/") {
            continue;
        }
        let namespace = hit
            .line
            .split("namespace")
            .nth(1)
            .and_then(|rest| rest.split(['"', '\'']).nth(1));
        if let Some(namespace) = namespace {
            out.by_namespace.entry(namespace.to_owned()).or_insert(path);
        }
    }
    out
}

/// 按 namespace 找 Mapper 接口。
pub fn find_java_by_namespace(project: &Project, namespace: &str) -> Option<(String, String)> {
    let simple = namespace.rsplit('.').next().unwrap_or(namespace);
    let paths = project.find_files(&format!("**/{simple}.java"), 10).ok()?;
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

/// 按类名找 Java 类型，不知道是在哪里引用的。
pub fn find_java_by_name(project: &Project, name: &str) -> Option<(String, JavaType)> {
    find_java_from(project, name, None)
}

/// 按类名找 Java 类型。同名的类可能有好几个：带包名的按包名，否则按引用它的 `from` 的 import、
/// 同包、通配 import 依次判断，都没有线索时取第一个。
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
            _ => 2,
        };
        if rank == 0 {
            return Some((path, ty));
        }
        if best.as_ref().is_none_or(|(found, ..)| rank < *found) {
            best = Some((rank, path, ty));
        }
    }
    best.map(|(_, path, ty)| (path, ty))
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

/// 找 Mapper 对应的 XML：先按接口名，再按 namespace 校验。
pub fn find_xml(project: &Project, java: &JavaType) -> (Option<String>, Option<MapperXml>) {
    // 定义跳转只有 50ms 软超时：先用宿主索引按 namespace 定位 XML，避免逐个读全量 XML。
    let candidates = xml_candidates(project, java);
    let mut fallback = None;
    for path in candidates {
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        let Some(xml) = parse_mapper(&text) else {
            continue;
        };
        if xml.namespace.as_deref() == Some(java.fqn.as_str()) {
            return (Some(path), Some(xml));
        }
        if fallback.is_none() {
            fallback = Some((path, xml));
        }
    }
    (None, fallback.map(|(_, xml)| xml))
}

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

/// 找 Mapper 接口对应的实体类（优先 BaseMapper<T> 声明的 T）。
pub fn entity_for_mapper(project: &Project, java: &JavaType) -> Option<JavaType> {
    let name = java.base_mapper_entity.as_ref()?;
    find_java_from(project, name, Some(java)).map(|(_, t)| t)
}

/// 扫描项目中的 Mapper 接口（用于工具窗口）。
pub fn scan_mappers(project: &Project, limit: u32) -> Vec<MapperFile> {
    let mut paths = project
        .find_files("**/*Mapper.java", limit)
        .unwrap_or_default();
    paths.sort();
    let all = mapper_xmls(project);
    let mut out = Vec::new();
    for path in paths {
        if let Some(mapper) = load_mapper(project, &path, &all) {
            out.push(mapper);
        }
    }
    out
}

/// 项目里的 Java 类名（按文件名的简单类名去重），用于 `resultType` 等补全。
///
/// 结果按项目 generation 缓存：补全在编辑路径上，不能每次都遍历全部 Java 文件。
pub fn project_class_names(project: &Project) -> Vec<(String, String)> {
    /// 项目根路径 + generation + 类名列表；路径必须参与键，不同项目的 generation 会重复。
    type ClassNameCache = Mutex<Option<(String, u64, Vec<(String, String)>)>>;
    static CACHE: OnceLock<ClassNameCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let generation = project.generation().unwrap_or(0);
    let root = project.root().unwrap_or_default();
    if let Ok(guard) = cache.lock()
        && let Some((cached_root, cached_generation, names)) = guard.as_ref()
        && cached_root == &root
        && *cached_generation == generation
    {
        return names.clone();
    }
    let mut names = BTreeSet::new();
    for path in project.find_files("**/*.java", 20_000).unwrap_or_default() {
        let path = path.replace('\\', "/");
        let Some(file) = path.strip_suffix(".java") else {
            continue;
        };
        if file.contains("/src/test/") {
            continue;
        }
        let name = file.rsplit('/').next().unwrap_or(file).to_owned();
        // 包名直接取自目录，不逐个读文件。
        let fqn = file
            .split_once("src/main/java/")
            .map_or_else(|| name.clone(), |(_, rest)| rest.replace('/', "."));
        names.insert((name, fqn));
    }
    let names: Vec<_> = names.into_iter().collect();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((root, generation, names.clone()));
    }
    names
}

pub fn resolve_property(
    project: &Project,
    method: &Method,
    expr: &str,
) -> Option<(String, usize, usize)> {
    let expr = expr.trim();
    if expr.is_empty() || matches!(expr, "_parameter" | "value" | "parameter") {
        return None;
    }
    let mut parts = expr.split('.');
    let head = parts.next()?;
    let mut current: Option<JavaType> = None;
    let mut rest: Vec<&str> = parts.collect();
    if let Some(param) = method.params.iter().find(|p| p.name == head) {
        if rest.is_empty() {
            return Some((String::new(), param.name_start, param.name_end));
        }
        current = resolve_param_type(project, param);
    } else if method.params.len() == 1 {
        let param = &method.params[0];
        if let Some(ty) = resolve_param_type(project, param) {
            current = Some(ty);
            rest.insert(0, head);
        } else {
            return Some((String::new(), param.name_start, param.name_end));
        }
    } else if let Some(param) = method.params.iter().find(|p| {
        p.annotation("Param")
            .and_then(|a| a.value())
            .is_some_and(|v| v == head)
    }) {
        if rest.is_empty() {
            return Some((String::new(), param.name_start, param.name_end));
        }
        current = resolve_param_type(project, param);
    }
    let mut ty = current?;
    for (index, part) in rest.iter().enumerate() {
        let field = ty.fields.iter().find(|f| f.name == *part)?;
        if index + 1 == rest.len() {
            let (path, _) = find_java_by_name(project, &ty.name)?;
            return Some((path, field.name_start, field.name_end));
        }
        ty = find_java_by_name(project, &field.ty).map(|(_, t)| t)?;
    }
    None
}

/// 参数类型对应的实体（排除集合、Map、基本类型）。
pub fn resolve_param_type(project: &Project, param: &Param) -> Option<JavaType> {
    let ty = base_type(&param.ty);
    if ty.is_empty() || is_scalar(ty) || ty == "Object" {
        return None;
    }
    find_java_by_name(project, ty).map(|(_, t)| t)
}

pub fn base_type(ty: &str) -> &str {
    let ty = ty.trim();
    let ty = ty.strip_prefix("final ").unwrap_or(ty);
    let head = ty.split('<').next().unwrap_or(ty);
    let head = head.split('[').next().unwrap_or(head);
    head.rsplit('.').next().unwrap_or(head).trim()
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
