//! 一条 Wrapper 调用链：分析的结果，渲染的输入。
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct Toggle {
    pub id: String,
    /// 条件来源：`if (...)` 的表达式或布尔守卫参数。
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default)]
pub struct Call {
    pub method: String,
    /// 去除布尔守卫参数后的实参文本。
    pub args: Vec<String>,
    /// 什么时候执行：开关 id 与它应处的状态；`else` 里的调用在开关关闭时才执行。
    pub guards: Vec<(String, bool)>,
    /// `and(w -> …)` 的 lambda 里的调用；不是 lambda 或看不懂时没有。
    pub nested: Option<Vec<Call>>,
}

impl Call {
    fn to_json(&self) -> Value {
        json!({
            "method": self.method,
            "args": self.args,
            "guards": self.guards,
            "nested": self.nested.as_ref()
                .map(|calls| calls.iter().map(Call::to_json).collect::<Vec<_>>()),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Call {
            method: value["method"].as_str()?.to_owned(),
            args: strings(&value["args"]),
            guards: serde_json::from_value(value["guards"].clone()).unwrap_or_default(),
            nested: value["nested"]
                .as_array()
                .map(|calls| calls.iter().filter_map(Call::from_json).collect()),
        })
    }
}

pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item.as_str().unwrap_or("").to_owned())
        .collect()
}

#[derive(Clone, Debug)]
pub struct Chain {
    pub id: String,
    pub path: String,
    pub variable: String,
    pub wrapper_type: String,
    pub kind: String,
    pub entity: String,
    pub line: u32,
    pub toggles: Vec<Toggle>,
    pub calls: Vec<Call>,
    /// 交给了 `selectCount`、`count()` 这类只要数量的方法。
    pub counts: bool,
    /// 更新时还传了实体，SET 不全在 Wrapper 里。
    pub sets_entity: bool,
    /// 从源码里就能看出的、SQL 没有表达出来的内容。
    pub notes: Vec<String>,
}

impl Chain {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "path": self.path,
            "variable": self.variable,
            "wrapperType": self.wrapper_type,
            "kind": self.kind,
            "entity": self.entity,
            "line": self.line,
            "toggles": self.toggles.iter().map(|t| json!({
                "id": t.id, "label": t.label, "kind": t.kind,
            })).collect::<Vec<_>>(),
            "calls": self.calls.iter().map(Call::to_json).collect::<Vec<_>>(),
            "counts": self.counts,
            "setsEntity": self.sets_entity,
            "notes": self.notes,
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let calls = value["calls"]
            .as_array()?
            .iter()
            .filter_map(Call::from_json)
            .collect();
        let toggles: Vec<Toggle> = value["toggles"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(Toggle {
                            id: item["id"].as_str()?.to_owned(),
                            label: item["label"].as_str().unwrap_or("").to_owned(),
                            kind: item["kind"].as_str().unwrap_or("cond").to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Chain {
            id: value["id"].as_str()?.to_owned(),
            path: value["path"].as_str().unwrap_or("").to_owned(),
            variable: value["variable"].as_str().unwrap_or("").to_owned(),
            wrapper_type: value["wrapperType"].as_str().unwrap_or("").to_owned(),
            kind: value["kind"].as_str().unwrap_or("select").to_owned(),
            entity: value["entity"].as_str().unwrap_or("").to_owned(),
            line: value["line"].as_u64().unwrap_or(0) as u32,
            toggles,
            calls,
            counts: value["counts"].as_bool().unwrap_or(false),
            sets_entity: value["setsEntity"].as_bool().unwrap_or(false),
            notes: strings(&value["notes"]),
        })
    }
}
