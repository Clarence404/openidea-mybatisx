//! 语句里可以引用的名字。
use crate::project::java_files::find_java_from;
use crate::syntax::java::JavaType;
use crate::syntax::java::Method;
use crate::syntax::java::base_type;
use crate::syntax::java::is_scalar;
use crate::syntax::java::type_name;
use crate::syntax::xml::tags;

/// 语句里可以引用的名字与类型：参数（及其属性）、foreach 与 bind 的局部变量。
/// `mapper` 是声明 `method` 的接口：参数类型同名时按它的 import 区分。
pub fn statement_names(
    project: &openidea_plugin::Project,
    mapper: Option<&JavaType>,
    method: &Method,
    body: &str,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let fields = |ty: &str| -> Vec<(String, String)> {
        let base = base_type(ty);
        if is_scalar(base) || matches!(base, "Object" | "Map" | "List" | "Collection" | "Set") {
            return Vec::new();
        }
        find_java_from(project, type_name(ty), mapper)
            .and_then(|(_, java)| {
                crate::codegen::method_name::mapping::entity_mapping(project, &java.fqn)
            })
            .map(|m| m.columns.into_iter().map(|c| (c.property, c.ty)).collect())
            .unwrap_or_default()
    };
    let element = |ty: &str| {
        ty.split_once('<')
            .map(|(_, inner)| inner.trim_end_matches('>').trim().to_owned())
            .or_else(|| ty.strip_suffix("[]").map(str::to_owned))
    };
    let only = method.only_param();
    for param in method.params.iter().filter(|p| !p.is_special()) {
        let own = fields(&param.ty);
        if only.is_some() && !own.is_empty() {
            out.extend(own);
            continue;
        }
        out.push((param.binding().to_owned(), param.ty.clone()));
        out.extend(
            own.into_iter()
                .map(|(name, ty)| (format!("{}.{name}", param.binding()), ty)),
        );
    }
    for (tag, _) in tags(body, "foreach") {
        let collection = crate::syntax::xml::attribute(tag, "collection").unwrap_or("");
        let named = out.iter().find(|(name, _)| name == collection);
        let ty = named
            .and_then(|(_, ty)| element(ty))
            .or_else(|| only.and_then(|p| element(&p.ty)))
            .unwrap_or_default();
        if let Some(item) = crate::syntax::xml::attribute(tag, "item") {
            out.push((item.to_owned(), ty.clone()));
            out.extend(
                fields(&ty)
                    .into_iter()
                    .map(|(name, ty)| (format!("{item}.{name}"), ty)),
            );
        }
    }
    for name in crate::syntax::xml::local_vars(body) {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, String::new()));
        }
    }
    out
}
