//! 读懂的方法名变成 SQL。
use crate::codegen::method_name::grammar::{Kind, State, Token, walk};
use crate::codegen::method_name::mapping::{Column, Mapping};
use crate::syntax::java::{Annotation, JavaType, Method, Param};
use crate::syntax::java::{base_type, is_scalar};
use crate::syntax::text::capitalize;
use openidea_plugin::Project;

/// 生成结果：方法声明与 XML 语句。
#[derive(Clone, Debug, PartialEq)]
pub struct Generated {
    pub returns: String,
    pub params: String,
    pub xml: String,
}

/// 方法还没有参数时的写法，只用来测试。
#[cfg(test)]
pub fn annotation_sql(name: &str, mapping: &Mapping) -> Option<String> {
    one_line(draft(name, &inline(mapping), &mut Params::default())?)
}

/// `@Select("…")` 里用的写法：一行，有动态标签时包在 `<script>` 里。占位符用方法实际声明的参数名；参数和方法名对不上时返回 `None`。
pub fn annotation_sql_for(text: &str, method: &Method, mapping: &Mapping) -> Option<String> {
    let mapping = inline(mapping);
    let mut asked = Params::default();
    draft(&method.name, &mapping, &mut asked)?;
    let bound = bind(&asked.slots, text, method, &mapping)?;
    one_line(draft(&method.name, &mapping, &mut Params::bound(bound))?)
}

/// 注解里引用不了 XML 的 `<sql>` 片段。
pub fn inline(mapping: &Mapping) -> Mapping {
    Mapping {
        column_list: None,
        ..mapping.clone()
    }
}

pub fn one_line(draft: Draft) -> Option<String> {
    let lines: Vec<_> = draft
        .lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.starts_with("<!--"))
        .collect();
    let sql = lines.join(" ");
    Some(if sql.contains('<') {
        format!("<script>{sql}</script>")
    } else {
        sql
    })
}

/// 语句要用到的一个参数。
#[derive(Clone, Debug)]
pub struct Slot {
    name: String,
    ty: String,
    shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// 实体属性的值，也可以从实体参数里取。
    Property,
    /// 别的单个值，如 `Between` 的两端。
    Value,
    /// `In` 的集合。
    List,
    /// 实体本身。
    Row,
    /// 一批实体。
    Rows,
}

#[derive(Default)]
pub struct Params {
    slots: Vec<Slot>,
    /// 方法已经声明时，每个参数在 `#{}` 里的写法，和 `slots` 按顺序对应。
    bound: Option<Vec<String>>,
}

impl Params {
    fn bound(names: Vec<String>) -> Self {
        Self {
            bound: Some(names),
            ..Self::default()
        }
    }

    /// 同名参数（`MoneyBefore…MoneyAfter`）第二个起加 `old` 前缀，与 MybatisX 一致。
    fn add(&mut self, name: &str, ty: &str, shape: Shape) -> String {
        let mut name = name.to_owned();
        while self.slots.iter().any(|slot| slot.name == name) {
            name = format!("old{}", capitalize(&name));
        }
        let written = self
            .bound
            .as_ref()
            .and_then(|names| names.get(self.slots.len()).cloned());
        self.slots.push(Slot {
            name: name.clone(),
            ty: ty.to_owned(),
            shape,
        });
        written.unwrap_or(name)
    }

    fn property(&mut self, column: &Column) -> String {
        self.add(&column.property, &column.ty, Shape::Property)
    }

    /// 实体参数，返回取它的属性时的前缀；生成的声明不加 `@Param`，没有前缀。
    fn row(&mut self, mapping: &Mapping) -> String {
        let name = crate::syntax::text::to_camel_case(&mapping.entity, false);
        let written = self.add(&name, &mapping.entity, Shape::Row);
        if self.bound.is_some() {
            written
        } else {
            String::new()
        }
    }

    fn declaration(&self) -> String {
        let one = |slot: &Slot| match slot.shape {
            Shape::Row => format!("{} {}", slot.ty, slot.name),
            _ => format!("@Param(\"{0}\") {1} {0}", slot.name, slot.ty),
        };
        self.slots.iter().map(one).collect::<Vec<_>>().join(", ")
    }
}

/// 查询结果的形状，决定 `<select>` 用什么结果属性。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rows {
    None,
    Count,
    Entity,
    /// 只查了其中几列。
    Columns(usize),
}

pub struct Draft {
    returns: String,
    tag: &'static str,
    rows: Rows,
    lines: Vec<String>,
}

impl Draft {
    fn finish(self, name: &str, attrs: &str, params: &Params) -> Generated {
        Generated {
            xml: statement(self.tag, name, attrs, &self.lines),
            returns: self.returns,
            params: params.declaration(),
        }
    }
}

pub fn generate(name: &str, mapping: &Mapping) -> Option<Generated> {
    let mut params = Params::default();
    let draft = draft(name, mapping, &mut params)?;
    let attrs = default_result(draft.rows, mapping);
    Some(draft.finish(name, &attrs, &params))
}

pub fn default_result(rows: Rows, mapping: &Mapping) -> String {
    match (rows, &mapping.result_map) {
        (Rows::None, _) => String::new(),
        (Rows::Count, _) => " resultType=\"int\"".into(),
        (_, Some(id)) => format!(" resultMap=\"{id}\""),
        (_, None) => format!(" resultType=\"{}\"", mapping.entity_fqn),
    }
}

/// 已经声明的方法为什么不能按名字生成。
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// 方法名推不出 SQL。
    Name,
    /// 参数和方法名对不上；附上方法名需要的参数。
    Params(String),
    /// 返回类型装不下查出来的内容。
    Returns,
}

/// 为已经声明的方法生成语句：占位符用它自己的参数名，结果用它自己的返回类型。
/// 对不上时不生成，猜错的语句要到运行时才报错，或者悄悄查错数据。
pub fn generate_for(
    project: &Project,
    text: &str,
    java: &JavaType,
    method: &Method,
    mapping: &Mapping,
) -> Result<Generated, Refusal> {
    let mut asked = Params::default();
    let rows = draft(&method.name, mapping, &mut asked)
        .ok_or(Refusal::Name)?
        .rows;
    let bound = bind(&asked.slots, text, method, mapping)
        .ok_or_else(|| Refusal::Params(asked.declaration()))?;
    let attrs = result_of(project, java, method, rows, mapping).ok_or(Refusal::Returns)?;
    let mut params = Params::bound(bound);
    let draft = draft(&method.name, mapping, &mut params).ok_or(Refusal::Name)?;
    Ok(draft.finish(&method.name, &attrs, &params))
}

pub fn result_of(
    project: &Project,
    java: &JavaType,
    method: &Method,
    rows: Rows,
    mapping: &Mapping,
) -> Option<String> {
    let ty = crate::codegen::statement::row_type(method);
    let simple = base_type(ty);
    let single = is_scalar(simple) || matches!(simple, "BigInteger" | "Object");
    let own = match rows {
        Rows::None => return Some(String::new()),
        // 结果交给 ResultHandler。
        _ if ty.is_empty() || ty == "void" => false,
        Rows::Count => match simple {
            "int" | "Integer" => false,
            "long" | "Long" | "short" | "Short" | "BigDecimal" | "BigInteger" => true,
            _ => return None,
        },
        _ if simple == mapping.entity => false,
        Rows::Columns(1) => true,
        _ if single => return None,
        _ => true,
    };
    Some(if own {
        crate::codegen::statement::result_attr(project, java, ty, Some(mapping))
    } else {
        default_result(rows, mapping)
    })
}

/// `@Param("x")`，写成全限定名的也算。
pub fn param_name(param: &Param) -> Option<&str> {
    param
        .annotations
        .iter()
        .find(|a| a.name.rsplit('.').next() == Some("Param"))
        .and_then(Annotation::value)
}

/// 集合或数组参数：没有 `@Param` 时 MyBatis 给它的名字，和元素类型。
pub fn elements<'a>(text: &str, param: &'a Param) -> Option<(&'static str, &'a str)> {
    let ty = param.ty.trim();
    // 解析时已经去掉了 `Long... ids` 的点，要看原文。
    if text
        .get(param.start..param.name_start)
        .is_some_and(|head| head.contains("..."))
    {
        return Some(("array", ty));
    }
    if let Some(element) = ty.strip_suffix("[]") {
        return Some(("array", element.trim()));
    }
    let name = match base_type(ty) {
        "List" | "ArrayList" | "LinkedList" => "list",
        "Collection" | "Set" | "HashSet" | "LinkedHashSet" | "Iterable" => "collection",
        _ => return None,
    };
    let inner = ty
        .split_once('<')
        .and_then(|(_, inner)| inner.trim_end().strip_suffix('>'))
        .unwrap_or("");
    let inner = inner.trim();
    Some((name, inner.strip_prefix("? extends ").unwrap_or(inner)))
}

/// 类型属于哪一类。
pub fn family(ty: &str) -> &str {
    match base_type(ty) {
        "int" | "Integer" | "long" | "Long" | "short" | "Short" | "byte" | "Byte" | "double"
        | "Double" | "float" | "Float" | "BigDecimal" | "BigInteger" => "number",
        "String" | "char" | "Character" => "text",
        "boolean" | "Boolean" => "boolean",
        "Date" | "LocalDate" | "LocalDateTime" | "LocalTime" | "Timestamp" | "OffsetDateTime"
        | "Instant" | "ZonedDateTime" => "time",
        other => other,
    }
}

/// 方法名需要的每个参数，在已声明的方法里怎么引用。对不上时返回 `None`。
pub fn bind(slots: &[Slot], text: &str, method: &Method, mapping: &Mapping) -> Option<Vec<String>> {
    let declared: Vec<&Param> = method.params.iter().filter(|p| !p.is_special()).collect();
    // 只有一个参数时 MyBatis 不按名字找。分页对象也占一个参数，只有这两种类型不算。
    let alone = method
        .params
        .iter()
        .filter(|p| !matches!(base_type(&p.ty), "RowBounds" | "ResultHandler"))
        .count()
        == 1;
    let name = |param: &Param| param_name(param).unwrap_or(&param.name).to_owned();
    let reference = |param: &Param| match elements(text, param) {
        Some((default, _)) if alone && param_name(param).is_none() => default.to_owned(),
        _ => name(param),
    };
    let prefix = |param: &Param| {
        if alone && param_name(param).is_none() {
            String::new()
        } else {
            format!("{}.", name(param))
        }
    };
    let is_entity = |ty: &str| base_type(ty) == mapping.entity;
    // 方法名用不上的参数，生成的 SQL 会悄悄忽略它。
    if slots.is_empty() {
        return declared.is_empty().then(Vec::new);
    }
    if let [param] = declared.as_slice() {
        let many = elements(text, param);
        match slots {
            [slot] if slot.shape == Shape::Row => {
                return (many.is_none() && is_entity(&param.ty)).then(|| vec![prefix(param)]);
            }
            [slot] if slot.shape == Shape::Rows => {
                return many
                    .is_some_and(|(_, element)| is_entity(element))
                    .then(|| vec![reference(param)]);
            }
            _ if many.is_none() && is_entity(&param.ty) => {
                // 同一个属性用两次（`MoneyBefore…MoneyAfter`）时，实体里只有一个值。
                return slots
                    .iter()
                    .map(|slot| {
                        let own = slot.shape == Shape::Property
                            && mapping.columns.iter().any(|c| c.property == slot.name);
                        own.then(|| format!("{}{}", prefix(param), slot.name))
                    })
                    .collect();
            }
            _ => {}
        }
    }
    let paired = pair(slots, text, &declared)?;
    Some(paired.into_iter().map(reference).collect())
}

/// 方法名要的每个参数是哪个声明的参数。先看名字，剩下的看类型，再看类别（都是数、都是时间）。
/// 同一种有几个时按顺序；两边个数不同就分不清谁是谁，留给下一步。
pub fn pair<'a>(slots: &[Slot], text: &str, declared: &[&'a Param]) -> Option<Vec<&'a Param>> {
    fn exact(ty: &str) -> &str {
        boxed(base_type(ty))
    }
    if declared.len() != slots.len() {
        return None;
    }
    // 是不是集合，和（元素的）类型。
    let wanted: Vec<_> = slots
        .iter()
        .map(|slot| match (slot.shape, slot.ty.split_once('<')) {
            (Shape::List, Some((_, element))) => (true, element.trim_end_matches('>')),
            _ => (false, slot.ty.as_str()),
        })
        .collect();
    let given: Vec<_> = declared
        .iter()
        .map(|param| match elements(text, param) {
            Some((_, element)) => (true, element),
            None => (false, param.ty.as_str()),
        })
        .collect();
    let named = |slot: &Slot| {
        let mut params = declared.iter();
        params.position(|param| param_name(param).unwrap_or(&param.name) == slot.name)
    };
    let mut found: Vec<Option<usize>> = slots.iter().map(named).collect();
    for kind in [exact as fn(&str) -> &str, family] {
        let before = found.clone();
        for (i, (many, ty)) in wanted.iter().enumerate() {
            let alike = |other: &(bool, &str)| other.0 == *many && kind(other.1) == kind(ty);
            let same: Vec<_> = (0..slots.len())
                .filter(|&k| before[k].is_none() && alike(&wanted[k]))
                .collect();
            let params: Vec<_> = (0..declared.len())
                .filter(|&j| !before.contains(&Some(j)) && alike(&given[j]))
                .collect();
            if same.len() == params.len()
                && let Some(nth) = same.iter().position(|&k| k == i)
            {
                found[i] = Some(params[nth]);
            }
        }
    }
    let left: Vec<_> = (0..declared.len())
        .filter(|&j| !found.contains(&Some(j)))
        .collect();
    let mut left = left.into_iter();
    let pairs = found.into_iter().zip(&wanted).map(|(found, wanted)| {
        let j = found.or_else(|| left.next())?;
        let (many, ty) = given[j];
        // 类型对不上时，没写元素类型的集合可以用；只有一个参数时，写成什么类型都行。
        let usable = if many {
            ty.is_empty()
        } else {
            slots.len() == 1 && is_scalar(base_type(ty))
        };
        (many == wanted.0 && (found.is_some() || usable)).then(|| declared[j])
    });
    pairs.collect()
}

pub fn draft(name: &str, mapping: &Mapping, params: &mut Params) -> Option<Draft> {
    let columns = &mapping.columns;
    let mut path = Vec::new();
    if columns.is_empty()
        || mapping.table.is_empty()
        || !walk(State::Start, name, columns, &mut path)
    {
        return None;
    }
    let Some(Token::Verb(kind)) = path.first().cloned() else {
        return None;
    };
    let tokens = &path[1..];
    if kind == Kind::Insert {
        let Some(Token::Insert(variant)) = tokens.first() else {
            return None;
        };
        return Some(insert(variant, mapping, params));
    }

    if tokens.first() == Some(&Token::Insert("Selective")) {
        return update_selective(mapping, params);
    }

    let by = tokens.iter().position(|t| *t == Token::By);
    let order = tokens.iter().position(|t| *t == Token::OrderBy);
    let head_end = by.or(order).unwrap_or(tokens.len());
    let picked: Vec<&Column> = tokens[..head_end]
        .iter()
        .filter_map(|t| match t {
            Token::Field(i) => Some(&columns[*i]),
            _ => None,
        })
        .collect();
    let filter = by.map_or(&[][..], |by| &tokens[by + 1..order.unwrap_or(tokens.len())]);
    // 方法名自己写了逻辑删除字段（清理已删除的行、恢复一行）时照它的意思，不再加条件。
    let logic = mapping.logic.as_ref().and_then(|logic| {
        let column = columns.iter().find(|c| c.property == logic.property)?;
        let filtered = filter
            .iter()
            .any(|t| matches!(t, Token::Field(i) if columns[*i].property == logic.property));
        let written = kind == Kind::Update && picked.contains(&column);
        (!filtered && !written).then_some((logic, column))
    });

    let mut lines: Vec<String> = Vec::new();
    match kind {
        Kind::Select => {
            lines.push("select".into());
            if !picked.is_empty() {
                let names: Vec<_> = picked.iter().map(|c| c.sql()).collect();
                lines.push(names.join(", "));
            } else if let Some(id) = &mapping.column_list {
                lines.push(format!("<include refid=\"{id}\"/>"));
            } else {
                let names: Vec<_> = columns.iter().map(Column::sql).collect();
                lines.push(names.join(", "));
            }
            lines.push(format!("from {}", mapping.table));
        }
        Kind::Count => {
            lines.push("select count(*)".into());
            lines.push(format!("from {}", mapping.table));
        }
        Kind::Update => {
            lines.push(format!("update {}", mapping.table));
            for (i, column) in picked.iter().enumerate() {
                let param = params.property(column);
                let lead = if i == 0 { "set " } else { "    " };
                let comma = if i + 1 < picked.len() { "," } else { "" };
                lines.push(format!(
                    "{lead}{} = {}{comma}",
                    column.sql(),
                    column.placeholder(&param)
                ));
            }
        }
        Kind::Delete => match logic {
            Some((logic, column)) => {
                lines.push(format!("update {}", mapping.table));
                lines.push(format!("set {} = {}", column.sql(), logic.deleted));
            }
            None => lines.push(format!("delete from {}", mapping.table)),
        },
        Kind::Insert => unreachable!("handled above"),
    }

    let mut wheres = conditions(filter, columns, params);
    if let Some((logic, column)) = logic {
        // `a OR b` 要先括起来，否则条件只管住最后一段。
        if filter.contains(&Token::Or) {
            wheres[0].insert(0, '(');
            wheres.last_mut()?.push(')');
        }
        let and = if wheres.is_empty() { "" } else { "AND " };
        wheres.push(format!("{and}{} {}", column.sql(), logic.kept));
    }
    if !wheres.is_empty() {
        lines.push("where".into());
        lines.append(&mut wheres);
    }
    if let Some(order) = order {
        let mut sorts: Vec<String> = Vec::new();
        for token in &tokens[order + 1..] {
            match token {
                Token::Field(i) => sorts.push(columns[*i].sql()),
                Token::Desc => {
                    if let Some(last) = sorts.last_mut() {
                        last.push_str(" desc");
                    }
                }
                _ => {}
            }
        }
        lines.push(format!("order by {}", sorts.join(", ")));
    }
    if logic.is_some_and(|(logic, _)| logic.assumed) {
        let note = tr!(
            "逻辑删除用的是默认值，项目的全局配置不同时请对应修改",
            "Logical delete uses the default values. Change them if the global configuration differs"
        );
        lines.insert(0, format!("<!-- {note} -->"));
    }

    let (tag, returns, rows) = match kind {
        Kind::Select => {
            let returns = if tokens.first() == Some(&Token::One) {
                mapping.entity.clone()
            } else {
                format!("List<{}>", mapping.entity)
            };
            let rows = match picked.len() {
                0 => Rows::Entity,
                n => Rows::Columns(n),
            };
            ("select", returns, rows)
        }
        Kind::Count => ("select", "int".into(), Rows::Count),
        Kind::Delete if logic.is_none() => ("delete", "int".into(), Rows::None),
        _ => ("update", "int".into(), Rows::None),
    };
    Some(Draft {
        returns,
        tag,
        rows,
        lines,
    })
}

pub fn conditions(tokens: &[Token], columns: &[Column], params: &mut Params) -> Vec<String> {
    let mut lines = Vec::new();
    let mut join = "";
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::And => join = "AND ",
            Token::Or => join = "OR ",
            Token::Field(at) => {
                let column = &columns[*at];
                let suffix = match tokens.get(i + 1) {
                    Some(Token::Suffix(s)) => {
                        i += 1;
                        *s
                    }
                    _ => "Equals",
                };
                for (n, line) in condition(column, suffix, params).into_iter().enumerate() {
                    lines.push(if n == 0 {
                        format!("{join}{line}")
                    } else {
                        line
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    lines
}

pub fn condition(column: &Column, suffix: &str, params: &mut Params) -> Vec<String> {
    let name = &column.sql();
    let mut binary = |op: &str| {
        let param = params.property(column);
        vec![format!("{name} {op} {}", column.placeholder(&param))]
    };
    match suffix {
        "Equals" | "Is" => binary("="),
        "LessThan" | "Before" => binary("<![CDATA[ < ]]>"),
        "LessThanEqual" => binary("<![CDATA[ <= ]]>"),
        "GreaterThan" | "After" => binary(">"),
        "GreaterThanEqual" => binary(">="),
        "Like" => binary("like"),
        "NotLike" => binary("not like"),
        "Not" => binary("<![CDATA[ <> ]]>"),
        "IsNull" => vec![format!("{name} is null")],
        "IsNotNull" | "NotNull" => vec![format!("{name} is not null")],
        "True" => vec![format!("{name} = true")],
        "False" => vec![format!("{name} = false")],
        "Between" => {
            let tip = column.tip();
            let begin = params.add(&format!("begin{tip}"), &column.ty, Shape::Value);
            let end = params.add(&format!("end{tip}"), &column.ty, Shape::Value);
            vec![format!(
                "{name} between {} and {}",
                column.placeholder(&begin),
                column.placeholder(&end)
            )]
        }
        "In" | "NotIn" => {
            let list = params.add(
                &format!("{}List", column.property),
                &format!("Collection<{}>", boxed(&column.ty)),
                Shape::List,
            );
            let op = if suffix == "In" { "in" } else { "not in" };
            vec![
                format!("{name} {op}"),
                format!(
                    "<foreach collection=\"{list}\" item=\"item\" open=\"(\" close=\")\" separator=\",\">"
                ),
                format!("    {}", column.placeholder("item")),
                "</foreach>".into(),
            ]
        }
        // MybatisX 把 StartWith 写成 CONCAT('%', x)、EndWith 写成 CONCAT(x, '%')，两者正好反了；
        // 这里按名字的意思生成。
        "StartWith" | "EndWith" | "Containing" => {
            let param = params.property(column);
            let value = column.placeholder(&param);
            vec![match suffix {
                "StartWith" => format!("{name} like CONCAT({value}, '%')"),
                "EndWith" => format!("{name} like CONCAT('%', {value})"),
                _ => format!("{name} like CONCAT('%', {value}, '%')"),
            }]
        }
        "IgnoreCase" => {
            let param = params.property(column);
            vec![format!(
                "UPPER({name}) = UPPER({})",
                column.placeholder(&param)
            )]
        }
        _ => Vec::new(),
    }
}

/// 按主键更新非空字段；没有主键就不生成，免得更新整张表。
pub fn update_selective(mapping: &Mapping, params: &mut Params) -> Option<Draft> {
    let property = mapping.key.as_deref().unwrap_or("id");
    let key = mapping.columns.iter().find(|c| c.property == property)?;
    let prefix = params.row(mapping);
    let mut lines = vec![format!("update {}", mapping.table), "<set>".into()];
    for c in mapping.columns.iter().filter(|c| c.property != property) {
        let value = format!("{prefix}{}", c.property);
        lines.push(format!(
            "    <if test=\"{value} != null\">{} = {},</if>",
            c.sql(),
            c.placeholder(&value)
        ));
    }
    lines.push("</set>".into());
    lines.push(format!(
        "where {} = {}",
        key.sql(),
        key.placeholder(&format!("{prefix}{property}"))
    ));
    Some(Draft {
        returns: "int".into(),
        tag: "update",
        rows: Rows::None,
        lines,
    })
}

pub fn insert(variant: &str, mapping: &Mapping, params: &mut Params) -> Draft {
    let columns = &mapping.columns;
    let names = columns
        .iter()
        .map(Column::sql)
        .collect::<Vec<_>>()
        .join(", ");
    let values = |prefix: &str| {
        columns
            .iter()
            .map(|c| c.placeholder(&format!("{prefix}{}", c.property)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let table = &mapping.table;
    let mut lines = Vec::new();
    let mut rows = || {
        let single = crate::syntax::text::to_camel_case(&mapping.entity, false);
        params.add(
            &format!("{single}Collection"),
            &format!("Collection<{}>", mapping.entity),
            Shape::Rows,
        )
    };
    match variant {
        "All" => {
            let prefix = params.row(mapping);
            lines.push(format!("insert into {table}"));
            lines.push(format!("({names})"));
            lines.push("values".into());
            lines.push(format!("({})", values(&prefix)));
        }
        "Selective" => {
            let prefix = params.row(mapping);
            lines.push(format!("insert into {table}"));
            for value in [false, true] {
                if value {
                    lines.push("values".into());
                }
                lines.push("<trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">".into());
                for c in columns {
                    let property = format!("{prefix}{}", c.property);
                    let text = if value {
                        c.placeholder(&property)
                    } else {
                        c.sql()
                    };
                    lines.push(format!("    <if test=\"{property} != null\">{text},</if>"));
                }
                lines.push("</trim>".into());
            }
        }
        "Batch" => {
            let list = rows();
            lines.push(format!("insert into {table} ({names})"));
            lines.push("values".into());
            lines.push(format!(
                "<foreach collection=\"{list}\" item=\"item\" separator=\",\">"
            ));
            lines.push(format!("    ({})", values("item.")));
            lines.push("</foreach>".into());
        }
        "BatchWithAll" => {
            let list = rows();
            lines.push("insert all".into());
            lines.push(format!("<foreach collection=\"{list}\" item=\"item\">"));
            lines.push(format!("    into {table} ({names})"));
            lines.push(format!("    values ({})", values("item.")));
            lines.push("</foreach>".into());
            lines.push("select 1 from dual".into());
        }
        _ => {
            let list = rows();
            lines.push(format!("insert into {table} ({names})"));
            lines.push("(".into());
            lines.push(format!(
                "<foreach collection=\"{list}\" item=\"item\" separator=\"union all\">"
            ));
            lines.push(format!("    select {} from dual", values("item.")));
            lines.push("</foreach>".into());
            lines.push(")".into());
        }
    }
    Draft {
        returns: "int".into(),
        tag: "insert",
        rows: Rows::None,
        lines,
    }
}

pub fn statement(tag: &str, id: &str, attrs: &str, lines: &[String]) -> String {
    let mut out = format!("    <{tag} id=\"{id}\"{attrs}>\n");
    for line in lines {
        out.push_str("        ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("    </{tag}>"));
    out
}

pub fn boxed(ty: &str) -> &str {
    match ty {
        "int" => "Integer",
        "long" => "Long",
        "short" => "Short",
        "byte" => "Byte",
        "double" => "Double",
        "float" => "Float",
        "boolean" => "Boolean",
        "char" => "Character",
        other => other,
    }
}

pub fn jdbc_type(ty: &str) -> Option<&'static str> {
    Some(match ty.rsplit('.').next().unwrap_or(ty) {
        "String" => "VARCHAR",
        "Integer" | "int" | "Long" | "long" | "Short" | "short" | "BigInteger" => "NUMERIC",
        "BigDecimal" => "DECIMAL",
        "Double" | "double" => "DOUBLE",
        "Float" | "float" => "FLOAT",
        "Byte" | "byte" => "TINYINT",
        "Boolean" | "boolean" => "BOOLEAN",
        "Date" | "LocalDateTime" | "Timestamp" => "TIMESTAMP",
        "LocalDate" => "DATE",
        "LocalTime" => "TIME",
        "byte[]" | "Byte[]" => "BLOB",
        _ => return None,
    })
}
