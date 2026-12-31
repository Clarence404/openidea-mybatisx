//! 「代码生成」页。
use crate::codegen::settings::GenSettings;
use crate::codegen::templates;
use openidea_plugin::{Error, Invocation};
use serde_json::{Value, json};

pub fn codegen_options(ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let sources: Vec<_> = crate::config::sources::data_source_choices(&project)
        .into_iter()
        .map(|choice| {
            json!({
                "sourceId": choice.source.source_id,
                "name": choice.source.name,
                "driver": choice.source.driver,
                "connected": choice.connected,
            })
        })
        .collect();
    Ok(json!({
        "settings": GenSettings::load().to_json(),
        "sources": sources,
        "templates": templates::all(),
    }))
}

pub fn codegen_schemas(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    Ok(json!({"schemas": project.database_schemas(source_id)?}))
}

pub fn codegen_tables(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    Ok(json!({"tables": project.database_tables(source_id, schema)?}))
}

pub fn codegen_table(params: &Value, ctx: &Invocation) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据表", "Choose a table")))?;
    let info = project.database_table_schema(&openidea_plugin::DatabaseTableRef {
        source_id: source_id.to_owned(),
        catalog: None,
        schema: schema.to_owned(),
        table: table.to_owned(),
    })?;
    Ok(json!({"schema": info}))
}

pub fn codegen_preview(params: &Value, ctx: &Invocation, write: bool) -> Result<Value, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| Error::Invalid(tr!("没有打开的项目", "No project is open")))?;
    let source_id = params["sourceId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据源", "Choose a data source")))?;
    let schema = params["schema"].as_str().unwrap_or("");
    let table = params["table"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::Invalid(tr!("请选择数据表", "Choose a table")))?;
    let table = crate::codegen::table::Table::read(&project, source_id, schema, table)?;
    let settings = GenSettings::from_json(params.get("settings").unwrap_or(&json!({})));
    let files = crate::codegen::bundle::render_bundle(&project, &table, &settings)?;
    let results = if write {
        let merge_entity = params
            .get("mergeEntity")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        crate::codegen::bundle::apply_bundle(&project, &files, merge_entity)?
    } else {
        Vec::new()
    };
    Ok(json!({
        "files": files.iter().map(|file| file.to_json()).collect::<Vec<_>>(),
        "results": results,
        "settings": settings.to_json(),
    }))
}

#[cfg(test)]
#[path = "codegen_tests.rs"]
mod tests;
