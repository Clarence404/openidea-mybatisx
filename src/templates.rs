//! 代码模板：默认模板写入插件存储后可直接编辑，生成代码时按变量渲染。
use std::collections::BTreeMap;

use openidea_plugin::{Error, host};
use serde_json::json;

pub const KINDS: [&str; 6] = [
    "entity",
    "mapper",
    "xml",
    "service",
    "serviceImpl",
    "controller",
];

const ENTITY: &str = r#"package {{basePackage}}.entity;

{{imports}}
{{annotations}}public class {{class}} {
{{fields}}}
"#;

const MAPPER: &str = r#"package {{basePackage}}.{{mapperPackage}};

import com.baomidou.mybatisplus.core.mapper.BaseMapper;
import {{basePackage}}.entity.{{entity}};
import org.apache.ibatis.annotations.Mapper;

/**
 * {{entity}} 数据访问接口。
 */
@Mapper
public interface {{class}}Mapper extends BaseMapper<{{entity}}> {
}
"#;

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE mapper PUBLIC "-//mybatis.org//DTD Mapper 3.0//EN" "https://mybatis.org/dtd/mybatis-3-mapper.dtd">
<mapper namespace="{{basePackage}}.{{mapperPackage}}.{{class}}Mapper">
{{body}}
</mapper>
"#;

const SERVICE: &str = r#"package {{basePackage}}.service;

import com.baomidou.mybatisplus.extension.service.IService;
import {{basePackage}}.entity.{{entity}};

/**
 * {{entity}} 业务接口。
 */
public interface {{class}}Service extends IService<{{entity}}> {
}
"#;

const SERVICE_IMPL: &str = r#"package {{basePackage}}.service.impl;

import com.baomidou.mybatisplus.extension.service.impl.ServiceImpl;
import {{basePackage}}.entity.{{entity}};
import {{basePackage}}.{{mapperPackage}}.{{class}}Mapper;
import {{basePackage}}.service.{{class}}Service;
import org.springframework.stereotype.Service;

/**
 * {{entity}} 业务实现。
 */
@Service
public class {{class}}ServiceImpl extends ServiceImpl<{{class}}Mapper, {{entity}}> implements {{class}}Service {
}
"#;

const CONTROLLER: &str = r#"package {{basePackage}}.controller;

import {{basePackage}}.entity.{{entity}};
import {{basePackage}}.service.{{class}}Service;
import org.springframework.web.bind.annotation.*;

/**
 * {{entity}} 接口。
 */
@RestController
@RequestMapping("/{{route}}")
public class {{class}}Controller {

    private final {{class}}Service service;

    public {{class}}Controller({{class}}Service service) {
        this.service = service;
    }

    @GetMapping("/{id}")
    public {{entity}} getById(@PathVariable Long id) {
        return service.getById(id);
    }
}
"#;

/// 模板注释的英文写法；`接口。` 是前两条的结尾，放在最后。
const COMMENTS_EN: [(&str, &str); 4] = [
    ("数据访问接口。", "data access."),
    ("业务接口。", "service."),
    ("业务实现。", "service implementation."),
    ("接口。", "endpoints."),
];

pub fn label(kind: &str) -> &'static str {
    match kind {
        "entity" => "Entity",
        "mapper" => "Mapper",
        "xml" => "Mapper XML",
        "service" => "Service",
        "serviceImpl" => "Service Impl",
        "controller" => "Controller",
        _ => "Template",
    }
}

/// 内置模板。注释跟随界面语言，用户保存过的模板不受影响。
pub fn default_template(kind: &str) -> String {
    let template = match kind {
        "entity" => ENTITY,
        "mapper" => MAPPER,
        "xml" => XML,
        "service" => SERVICE,
        "serviceImpl" => SERVICE_IMPL,
        "controller" => CONTROLLER,
        _ => "",
    };
    if crate::i18n::is_zh() {
        return template.to_owned();
    }
    COMMENTS_EN
        .iter()
        .fold(template.to_owned(), |text, (zh, en)| text.replace(zh, en))
}

fn storage_key(kind: &str) -> String {
    format!("mybatisx.template.{kind}")
}

pub fn load(kind: &str) -> String {
    // 存储不可用时退回内置模板，避免设置页故障阻断代码生成。
    host::storage::get(&storage_key(kind))
        .ok()
        .flatten()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default_template(kind))
}

pub fn all() -> Vec<serde_json::Value> {
    KINDS
        .iter()
        .map(|kind| {
            let custom = host::storage::get(&storage_key(kind))
                .ok()
                .flatten()
                .is_some();
            json!({
                "id": kind,
                "label": label(kind),
                "content": load(kind),
                "custom": custom,
            })
        })
        .collect()
}

pub fn save(kind: &str, content: &str) -> Result<(), Error> {
    if !KINDS.contains(&kind) {
        return Err(Error::Invalid(tr!(
            "未知模板：{kind}",
            "Unknown template: {kind}"
        )));
    }
    host::storage::set(&storage_key(kind), content)
}

pub fn reset(kind: &str) -> Result<(), Error> {
    if !KINDS.contains(&kind) {
        return Err(Error::Invalid(tr!(
            "未知模板：{kind}",
            "Unknown template: {kind}"
        )));
    }
    host::storage::delete(&storage_key(kind))
}

pub fn render(template: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = template.to_owned();
    for (key, value) in values {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    out
}

pub fn sample_values(kind: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    values.insert("basePackage".into(), "com.example".into());
    values.insert("mapperPackage".into(), "mapper".into());
    values.insert("class".into(), "Demo".into());
    values.insert("entity".into(), "Demo".into());
    values.insert("table".into(), "demo".into());
    values.insert("route".into(), "demo".into());
    values.insert("author".into(), "demo".into());
    values.insert("imports".into(), "import lombok.Data;\n".into());
    values.insert("annotations".into(), "@Data\n@TableName(\"demo\")\n".into());
    values.insert(
        "fields".into(),
        tr!(
            "    /** 主键 */\n    @TableId(type = IdType.AUTO)\n    private Long id;\n\n",
            "    /** Primary key */\n    @TableId(type = IdType.AUTO)\n    private Long id;\n\n"
        ),
    );
    values.insert("body".into(), "".into());
    if kind == "xml" {
        values.insert(
            "body".into(),
            "\n    <select id=\"selectById\" resultType=\"com.example.entity.Demo\">\n        SELECT * FROM demo WHERE id = #{id}\n    </select>\n".into(),
        );
    }
    values
}

pub fn preview(kind: &str) -> Result<String, Error> {
    preview_content(kind, &load(kind))
}

pub fn preview_content(kind: &str, content: &str) -> Result<String, Error> {
    if !KINDS.contains(&kind) {
        return Err(Error::Invalid(tr!(
            "未知模板：{kind}",
            "Unknown template: {kind}"
        )));
    }
    Ok(render(content, &sample_values(kind)))
}
