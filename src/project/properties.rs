//! `#{user.name}` 这样的表达式指向哪个参数、哪个属性。
use crate::project::java_files::JavaFile;
use crate::syntax::java::{JavaType, Method};
use crate::syntax::java::{base_type, is_scalar, type_name};
use crate::syntax::xml::ObjectScope;
use openidea_plugin::{Location, Project};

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
        let capitalized = crate::syntax::text::capitalize(name);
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
                .or_else(|| JavaFile::find(project, &crate::syntax::text::capitalize(ty), mapper)),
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
pub fn element_type(ty: &str) -> &str {
    match (base_type(ty), ty.split_once('<')) {
        ("List" | "Set" | "Collection" | "ArrayList" | "HashSet" | "LinkedList", Some((_, of))) => {
            type_name(of.trim().trim_end_matches('>'))
        }
        _ => type_name(ty),
    }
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
