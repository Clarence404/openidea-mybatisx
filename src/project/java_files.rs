//! 按名字找 Java 类和接口。
use crate::syntax::java::{JavaType, named_like_mapper, parse_java};
use openidea_plugin::{Location, Project};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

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
            range: crate::syntax::text::range(&self.text, start, end),
        }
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
                range: crate::syntax::text::range(&source, java.name_start, java.name_end),
            })
        })
        .collect()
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
pub fn class_files(project: &Project) -> Rc<Vec<ClassFile>> {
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
