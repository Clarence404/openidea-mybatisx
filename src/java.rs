//! 轻量 Java 结构解析：只解析 Mapper、实体需要的包名、类型、方法和字段。
use crate::text::{after_last, find_matching, mask_java, parse_ident, qualified_ident, skip_ws};

#[derive(Clone, Debug, Default)]
pub struct Annotation {
    pub name: String,
    pub args: String,
    pub start: usize,
    pub end: usize,
}

impl Annotation {
    /// 注解的值：`("x")`、`(value = "x")` 或 `(name = "x")`；`fill = …` 这类设置不是值。
    pub fn value(&self) -> Option<&str> {
        self.arg("value")
            .or_else(|| self.arg("name"))
            .filter(|value| !value.is_empty())
    }

    /// 按名字取一个参数；没写名字的那个就是 `value`。
    pub fn arg(&self, name: &str) -> Option<&str> {
        self.raw_arg(name).map(trim_literal)
    }

    /// 参数的原文，字符串带着引号。
    fn raw_arg(&self, name: &str) -> Option<&str> {
        split_arguments(&self.args).into_iter().find_map(|part| {
            let (key, value) = match part.split_once('=') {
                Some((key, value)) if is_identifier(key.trim()) => (key.trim(), value),
                _ => ("value", part),
            };
            (key == name).then_some(value)
        })
    }

    /// `value` 里每个字符串的内容在文件里的位置；`{"a", "b"}`、`"a" + "b"` 和文本块都可以。
    pub fn value_literals(&self) -> Vec<(usize, usize)> {
        let Some(value) = self.raw_arg("value") else {
            return Vec::new();
        };
        // 参数原文紧挨着注解末尾的右括号。
        let args = self.end - 1 - self.args.len();
        let base = args + (value.as_ptr() as usize - self.args.as_ptr() as usize);
        string_literals(value)
            .into_iter()
            .map(|(start, end)| (base + start, base + end))
            .collect()
    }
}

/// 字符串字面量内容的位置；注释里的引号不算，没写完的字符串不要。
fn string_literals(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        let rest = &text[at..];
        let (open, close) = if rest.starts_with("//") {
            ("//", "\n")
        } else if rest.starts_with("/*") {
            ("/*", "*/")
        } else if rest.starts_with("\"\"\"") {
            ("\"\"\"", "\"\"\"")
        } else if ch == '"' {
            ("\"", "\"")
        } else if ch == '\'' {
            ("'", "'")
        } else {
            at += ch.len_utf8();
            continue;
        };
        let start = at + open.len();
        let mut escaped = false;
        let end = text[start..].char_indices().find(|&(i, c)| {
            if escaped || c == '\\' {
                escaped = !escaped;
                return false;
            }
            text[start + i..].starts_with(close)
        });
        let Some(end) = end.map(|(i, _)| start + i) else {
            break;
        };
        if ch == '"' {
            out.push((start, end));
        }
        at = end + close.len();
    }
    out
}

fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// 按顶层逗号拆开注解参数；字符串、括号里的逗号不算。
fn split_arguments(args: &str) -> Vec<&str> {
    let masked = mask_java(args);
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut from = 0;
    for (at, ch) in masked.char_indices() {
        match ch {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&args[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    out.push(&args[from..]);
    out
}

fn trim_literal(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

#[derive(Clone, Debug, Default)]
pub struct Param {
    pub name: String,
    pub ty: String,
    pub annotations: Vec<Annotation>,
    pub start: usize,
    /// 保留参数区间，供后续按参数定位的编辑使用。
    #[allow(dead_code)]
    pub end: usize,
    pub name_start: usize,
    pub name_end: usize,
}

impl Param {
    /// 按短名找注解，写成全限定名的也算。
    pub fn annotation(&self, name: &str) -> Option<&Annotation> {
        self.annotations
            .iter()
            .find(|a| a.name.rsplit('.').next() == Some(name))
    }

    /// `#{}` 里用的名字：`@Param` 的值优先于参数名。
    pub fn binding(&self) -> &str {
        match self.annotation("Param").and_then(Annotation::value) {
            // MyBatis-Plus 的常量，官方示例就这么写。
            Some("Constants.WRAPPER" | "WRAPPER") => "ew",
            Some("Constants.ENTITY" | "ENTITY") => "et",
            Some(name) => name,
            None => &self.name,
        }
    }

    /// `@Param` 里写的是别的常量，不知道它的值。
    pub fn has_unknown_binding(&self) -> bool {
        self.annotation("Param")
            .is_some_and(|a| !a.args.contains('"') && !matches!(self.binding(), "ew" | "et"))
    }

    /// 传给 MyBatis 用的参数，不会出现在 SQL 的参数里。
    fn is_for_mybatis(&self) -> bool {
        matches!(
            crate::project::base_type(&self.ty),
            "RowBounds" | "ResultHandler"
        )
    }

    /// 分页、结果处理器之类由 MyBatis 自己处理，不能在 SQL 里引用。
    pub fn is_special(&self) -> bool {
        matches!(
            crate::project::base_type(&self.ty).rsplit('.').next(),
            Some("RowBounds" | "ResultHandler" | "IPage" | "Page")
        )
    }

    pub fn has_annotation(&self, name: &str) -> bool {
        self.annotation(name).is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Method {
    pub name: String,
    pub return_type: String,
    pub params: Vec<Param>,
    pub annotations: Vec<Annotation>,
    pub start: usize,
    pub end: usize,
    pub name_start: usize,
    pub name_end: usize,
    pub has_body: bool,
}

impl Method {
    pub fn annotation(&self, name: &str) -> Option<&Annotation> {
        self.annotations.iter().find(|a| a.name == name)
    }

    pub fn is_abstract(&self) -> bool {
        !self.has_body
    }

    /// 唯一的、没写 `@Param` 的参数：SQL 里直接写它的属性，简单类型则写什么名字都行。
    pub fn only_param(&self) -> Option<&Param> {
        let mut params = self.params.iter().filter(|p| !p.is_for_mybatis());
        let only = params.next()?;
        (params.next().is_none() && !only.has_annotation("Param")).then_some(only)
    }

    pub fn sql_annotation(&self) -> Option<(&'static str, &Annotation)> {
        for (tag, name) in [
            ("select", "Select"),
            ("insert", "Insert"),
            ("update", "Update"),
            ("delete", "Delete"),
        ] {
            if let Some(a) = self.annotation(name) {
                return Some((tag, a));
            }
        }
        None
    }

    /// 注解 SQL 还包括 Provider 形式；检查窗口不能把它们误报成缺少 SQL。
    pub fn has_annotation_sql(&self) -> bool {
        self.sql_annotation().is_some()
            || [
                "SelectProvider",
                "InsertProvider",
                "UpdateProvider",
                "DeleteProvider",
            ]
            .iter()
            .any(|name| self.annotation(name).is_some())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Field {
    pub name: String,
    pub ty: String,
    /// 字段注解（如 @TableId），生成 CRUD 与表结构映射时要用。
    #[allow(dead_code)]
    pub annotations: Vec<Annotation>,
    #[allow(dead_code)]
    pub start: usize,
    #[allow(dead_code)]
    pub end: usize,
    pub name_start: usize,
    pub name_end: usize,
}

impl Field {
    /// 取字段上的指定注解。
    pub fn annotation(&self, name: &str) -> Option<&Annotation> {
        self.annotations.iter().find(|a| a.name == name)
    }
}

#[derive(Clone, Debug, Default)]
pub struct JavaType {
    /// 包名，用于按全限定名校验同名类。
    #[allow(dead_code)]
    pub package: String,
    pub name: String,
    /// class / interface / enum / record。
    #[allow(dead_code)]
    pub kind: String,
    pub fqn: String,
    pub name_start: usize,
    pub name_end: usize,
    pub annotations: Vec<Annotation>,
    /// 父类和接口的简单类名。
    pub supertypes: Vec<String>,
    /// 类的父类，按源码的写法（可能带包名），不含泛型参数。
    pub superclass: Option<String>,
    /// import 的全限定名，`a.b.*` 原样保留；不含静态导入。
    pub imports: Vec<String>,
    pub base_mapper_entity: Option<String>,
    pub methods: Vec<Method>,
    pub fields: Vec<Field>,
    /// 类型体起始位置，插入生成代码时使用。
    #[allow(dead_code)]
    pub body_start: usize,
    pub body_end: usize,
}

impl JavaType {
    pub fn is_mapper(&self) -> bool {
        // MapStruct 的注解也叫 `@Mapper`，接口也常放在 mapper 包里、继承项目自己的 `BaseMapper<D, E>`。
        if self.imports.iter().any(|i| i.starts_with("org.mapstruct."))
            || self
                .annotations
                .iter()
                .any(|a| a.name == "org.mapstruct.Mapper")
        {
            return false;
        }
        if self.base_mapper_entity.is_some()
            || self.supertypes.iter().any(|s| s.ends_with("BaseMapper"))
        {
            return true;
        }
        // Spring Data 的 `JpaRepository` 等也常叫 Dao、放在 dao 包里。
        self.annotations.iter().any(|a| a.name == "Mapper")
            || (self.looks_like_mapper()
                && !self.supertypes.iter().any(|s| s.ends_with("Repository")))
    }

    /// 用 `@MapperScan` 注册的接口自己没有任何标记，只能看名字和包名。
    fn looks_like_mapper(&self) -> bool {
        self.kind == "interface"
            && (["Mapper", "Dao", "DAO"]
                .iter()
                .any(|s| self.name.ends_with(s))
                || self
                    .package
                    .split('.')
                    .any(|p| matches!(p, "mapper" | "mappers" | "dao")))
    }

    pub fn table_name(&self) -> Option<String> {
        self.annotations
            .iter()
            .find(|a| a.name == "TableName")
            .and_then(|a| a.value())
            .map(str::to_owned)
    }
}

pub fn parse_java(text: &str) -> Option<JavaType> {
    let masked = mask_java(text);
    let package = parse_package(&masked).unwrap_or_default();
    let (kind, keyword_at) = find_type_keyword(&masked)?;
    let after = skip_ws(&masked, keyword_at + kind.len());
    let (name, name_end) = parse_ident(&masked, after);
    if name.is_empty() {
        return None;
    }
    let body_open = find_body_open(&masked, name_end)?;
    let body_end = find_matching(&masked, body_open, '{', '}')?;
    let header_start = member_start(&masked, keyword_at);
    let annotations = parse_annotations(text, &masked, header_start, body_open);
    let (type_params_end, components) = if kind == "record" {
        let after = skip_type_params(&masked, name_end);
        match find_matching(&masked, after, '(', ')') {
            Some(close) if masked[after..].starts_with('(') => {
                (close + 1, parse_params(text, &masked, after + 1, close))
            }
            _ => (after, Vec::new()),
        }
    } else {
        (skip_type_params(&masked, name_end), Vec::new())
    };
    let header = &masked[type_params_end.min(body_open)..body_open];
    let parents = parse_supertypes(header);
    let superclass = parents
        .iter()
        .find(|parent| parent.keyword == "extends" && kind == "class")
        .map(|parent| parent.name.to_owned());
    let base_mapper_entity = parents
        .iter()
        .find_map(|parent| mapped_entity(parent, &name));
    let supertypes = parents
        .iter()
        .map(|parent| simple_name(parent.name).to_owned())
        .collect();
    let (methods, mut fields) = parse_members(text, &masked, body_open, body_end);
    // record 的组件就是它的字段；体内只能再写静态字段。
    fields.splice(
        0..0,
        components.into_iter().map(|c| Field {
            name: c.name,
            ty: c.ty,
            annotations: c.annotations,
            start: c.start,
            end: c.end,
            name_start: c.name_start,
            name_end: c.name_end,
        }),
    );
    let fqn = if package.is_empty() {
        name.clone()
    } else {
        format!("{package}.{name}")
    };
    Some(JavaType {
        package,
        name,
        kind: kind.to_owned(),
        fqn,
        name_start: after,
        name_end,
        annotations,
        supertypes,
        superclass,
        imports: parse_imports(&masked[..header_start]),
        base_mapper_entity,
        methods,
        fields,
        body_start: body_open,
        body_end,
    })
}

fn parse_imports(masked: &str) -> Vec<String> {
    masked
        .split(';')
        .filter_map(|statement| {
            let name = statement.trim().strip_prefix("import")?;
            let name = name.strip_prefix(char::is_whitespace)?.trim();
            (!name.starts_with("static ")).then(|| name.to_owned())
        })
        .collect()
}

fn parse_package(masked: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = masked[from..].find("package") {
        let at = from + i;
        if at > 0
            && masked[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '.')
        {
            from = at + 7;
            continue;
        }
        let start = skip_ws(masked, at + 7);
        let end = masked[start..].find(';').map(|i| start + i)?;
        return Some(masked[start..end].trim().to_owned());
    }
    None
}

fn find_type_keyword(masked: &str) -> Option<(&'static str, usize)> {
    let mut depth = 0i32;
    let mut from = 0;
    while from < masked.len() {
        let rest = &masked[from..];
        let next = ["class", "interface", "enum", "record"]
            .iter()
            .filter_map(|kw| rest.find(kw).map(|i| (from + i, *kw)))
            .min_by_key(|(i, _)| *i);
        let Some((at, kw)) = next else { break };
        depth += masked[from..at].chars().filter(|c| *c == '{').count() as i32;
        depth -= masked[from..at].chars().filter(|c| *c == '}').count() as i32;
        let before = masked[..at].chars().next_back();
        let after = masked[at + kw.len()..].chars().next();
        let is_word =
            |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
        if depth <= 0
            && !before.is_some_and(|c| c == '.')
            && !is_word(before)
            && after.is_some_and(|c| c.is_whitespace())
            && !masked[..at].trim_end().ends_with("new")
        {
            return Some((kw, at));
        }
        from = at + kw.len();
    }
    None
}

fn find_body_open(masked: &str, mut i: usize) -> Option<usize> {
    let mut angle = 0i32;
    // record 的组件可以带 `@Size({…})`。
    let mut parens = 0i32;
    while i < masked.len() {
        let ch = masked[i..].chars().next()?;
        match ch {
            '<' => angle += 1,
            '>' => angle -= 1,
            '(' => parens += 1,
            ')' => parens -= 1,
            '{' if angle <= 0 && parens <= 0 => return Some(i),
            ';' if angle <= 0 => return None,
            _ => {}
        }
        i += ch.len_utf8();
    }
    None
}

/// 父类型在源码里的写法。
struct Parent<'a> {
    keyword: &'static str,
    /// 可能带包名，不含泛型参数。
    name: &'a str,
    /// 泛型参数，不含尖括号。
    args: &'a str,
}

/// 跳过类型名后面的 `<T extends A>`。
fn skip_type_params(masked: &str, name_end: usize) -> usize {
    let at = skip_ws(masked, name_end);
    if !masked[at..].starts_with('<') {
        return at;
    }
    find_matching(masked, at, '<', '>').map_or(at, |close| skip_ws(masked, close + 1))
}

/// 类型名和它的类型参数之后、`{` 之前的部分里的父类型。
fn parse_supertypes(header: &str) -> Vec<Parent<'_>> {
    let mut words = Vec::new();
    let mut depth = 0i32;
    let mut from = 0;
    for (at, ch) in header.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        if ch.is_whitespace() || ch == ',' {
            if depth <= 0 {
                words.push((from, at));
            }
            if depth <= 0 {
                from = at + ch.len_utf8();
            }
        }
    }
    words.push((from, header.len()));
    let mut keyword = "";
    let mut out: Vec<Parent> = Vec::new();
    for (from, to) in words {
        let word = header[from..to].trim();
        match word {
            "" => {}
            "extends" => keyword = "extends",
            "implements" => keyword = "implements",
            "permits" => keyword = "",
            _ if keyword.is_empty() => {}
            _ => {
                let (name, args) = word.split_once('<').unwrap_or((word, ""));
                let args = args.strip_suffix('>').unwrap_or(args);
                // `BaseMapper <User>`：泛型参数和名字之间有空格。
                if name.is_empty() {
                    if let Some(last) = out.last_mut() {
                        last.args = args;
                    }
                    continue;
                }
                out.push(Parent {
                    keyword,
                    name,
                    args,
                });
            }
        }
    }
    out
}

fn simple_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// 通用 Mapper 声明的实体。除了 `BaseMapper<User>`，常见的还有 `BaseMapperX<User>`、
/// `BaseMapperPlus<User, UserVo>`，以及把 Mapper 自己写在最前面的 `BaseMapperPlus<UserMapper, User, UserVo>`。
fn mapped_entity(parent: &Parent, mapper: &str) -> Option<String> {
    if !simple_name(parent.name).contains("BaseMapper") {
        return None;
    }
    split_top_level(parent.args, ',')
        .into_iter()
        .map(|arg| simple_name(arg.split('<').next().unwrap_or(arg).trim()))
        .find(|arg| !arg.is_empty() && *arg != mapper)
        .map(str::to_owned)
}

fn member_start(masked: &str, at: usize) -> usize {
    let mut i = at;
    // 从后往前走，`@JsonIgnoreProperties({"x"})` 的大括号在圆括号里，不是分隔。
    let mut parens = 0u32;
    while i > 0 {
        let ch = masked[..i].chars().next_back().unwrap_or(' ');
        match ch {
            ')' => parens += 1,
            '(' => parens = parens.saturating_sub(1),
            ';' | '}' | '{' if parens == 0 => break,
            _ => {}
        }
        i -= ch.len_utf8();
    }
    // i 已经在分隔符之后（没有分隔符时为 0）。
    skip_ws(masked, i)
}

fn parse_members(
    text: &str,
    masked: &str,
    body_open: usize,
    body_end: usize,
) -> (Vec<Method>, Vec<Field>) {
    let mut methods = Vec::new();
    let mut fields = Vec::new();
    let mut i = body_open + 1;
    while i < body_end {
        i = skip_ws(masked, i);
        while i < body_end && masked[i..].starts_with(';') {
            i = skip_ws(masked, i + 1);
        }
        if i >= body_end {
            break;
        }
        let start = i;
        let mut depth = 0i32;
        // `@Select({"…", "…"})` 的大括号在圆括号里，不是方法体。
        let mut parens = 0i32;
        let mut header_end = body_end;
        let mut body_at = None;
        let mut j = i;
        while j < body_end {
            let ch = masked[j..].chars().next().unwrap_or(' ');
            match ch {
                '(' => parens += 1,
                ')' => parens -= 1,
                '{' => {
                    if depth == 0 && parens == 0 {
                        body_at = Some(j);
                        header_end = j;
                        break;
                    }
                    depth += 1;
                }
                '}' => depth -= 1,
                ';' if depth == 0 => {
                    header_end = j;
                    break;
                }
                _ => {}
            }
            j += ch.len_utf8();
        }
        if header_end >= body_end {
            break;
        }
        let mut member_end = header_end + 1;
        if let Some(body_at) = body_at
            && let Some(close) = find_matching(masked, body_at, '{', '}')
        {
            member_end = close + 1;
        }
        let header_mask = &masked[start..header_end];
        let annotations = parse_annotations(text, masked, start, header_end);
        let mut cleaned = header_mask.to_owned();
        for a in &annotations {
            let from = a.start.saturating_sub(start);
            let to = a.end.saturating_sub(start).min(cleaned.len());
            if from < to {
                cleaned.replace_range(from..to, &" ".repeat(to - from));
            }
        }
        // 内部类、枚举和静态块不是字段，也不是方法。
        if body_at.is_some() && declares_type_or_block(&cleaned) {
            i = member_end;
            continue;
        }
        let paren = find_top_level(&cleaned, '(');
        // 顶层 `=` 表示字段带初始值，字段初始化器里的 Lambda（`r -> {`）不能当成方法声明。
        let assign = find_top_level(&cleaned, '=');
        // 带 `{`、没有参数也没有初始值的是 record 的紧凑构造器，不是字段。
        if body_at.is_some() && paren.is_none() && assign.is_none() {
            i = member_end;
            continue;
        }
        let is_field = match (assign, paren) {
            (Some(assign), Some(paren)) => assign < paren,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => true,
        };
        if !is_field && let Some(paren) = paren {
            let name_end = header_mask[..paren].trim_end().len();
            let name_start = after_last(&header_mask[..name_end], |c| {
                !(c.is_alphanumeric() || c == '_' || c == '$')
            });
            let name = &header_mask[name_start..name_end];
            if !name.is_empty()
                && !matches!(name, "if" | "for" | "while" | "switch" | "catch" | "new")
            {
                // 括号不配对时按无参数处理，避免用 paren 兜底产生倒置区间。
                let params = match find_matching(header_mask, paren, '(', ')') {
                    Some(close) => parse_params(text, masked, start + paren + 1, start + close),
                    None => Vec::new(),
                };
                let before = header_mask[..name_start].trim_end();
                let return_type = clean_type(before);
                methods.push(Method {
                    name: name.to_owned(),
                    return_type,
                    params,
                    annotations,
                    start,
                    end: member_end,
                    name_start: start + name_start,
                    name_end: start + name_end,
                    has_body: body_at.is_some(),
                });
            }
        } else if is_field {
            fields.extend(parse_fields(masked, start, header_end, annotations));
        }
        i = member_end;
    }
    (methods, fields)
}

/// 带 `{` 的成员头是内部类型（`public enum Status`）或初始化块（`static`、空）。
fn declares_type_or_block(header: &str) -> bool {
    // 有 `=` 的是字段：`Map<…> m = new HashMap<>() {`。
    if find_top_level(header, '=').is_some() {
        return false;
    }
    let mut words = header.split_whitespace().peekable();
    if words.peek().is_none() || header.trim() == "static" {
        return true;
    }
    words.take_while(|word| !word.contains('(')).any(|word| {
        matches!(
            word,
            "class" | "interface" | "enum" | "record" | "@interface"
        )
    })
}

fn find_top_level(masked: &str, needle: char) -> Option<usize> {
    let mut depth = 0i32;
    for (i, ch) in masked.char_indices() {
        match ch {
            '<' => depth += 1,
            // Lambda 的 `->` 不是泛型闭合。
            '>' if !masked[i..].starts_with("->") => depth -= 1,
            c if c == needle && depth <= 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn clean_type(before: &str) -> String {
    let mut out = before.trim();
    for modifier in [
        "public",
        "protected",
        "private",
        "static",
        "final",
        "abstract",
        "default",
        "synchronized",
        "native",
        "strictfp",
    ] {
        if let Some(rest) = out.strip_prefix(modifier)
            && rest.starts_with(char::is_whitespace)
        {
            out = rest.trim_start();
        }
    }
    out.trim().to_owned()
}

/// 一条字段声明；`String a, b = "x";` 是两个字段。
fn parse_fields(
    masked: &str,
    start: usize,
    end: usize,
    annotations: Vec<Annotation>,
) -> Vec<Field> {
    let mut cleaned = masked[start..end].to_owned();
    for a in &annotations {
        let from = a.start.saturating_sub(start);
        let to = a.end.saturating_sub(start).min(cleaned.len());
        if from < to {
            cleaned.replace_range(from..to, &" ".repeat(to - from));
        }
    }
    let mut out: Vec<Field> = Vec::new();
    let mut shared = String::new();
    for (from, to) in split_spans(&cleaned, 0, cleaned.len(), ',') {
        let eq = cleaned[from..to].find('=').map_or(to, |at| from + at);
        let left = cleaned[from..eq].trim_end();
        // `String a[]`：方括号写在名字后面，属于类型。
        let bare = left.trim_end_matches(|c: char| matches!(c, '[' | ']') || c.is_whitespace());
        let array = left[bare.len()..].contains('[');
        let name_start = after_last(bare, |c| !(c.is_alphanumeric() || c == '_' || c == '$'));
        let name = &bare[name_start..];
        if name.is_empty() || name == "return" {
            break;
        }
        if out.is_empty() {
            shared = clean_type(&bare[..name_start]);
            if shared.is_empty() {
                break;
            }
        } else if !bare[..name_start].trim().is_empty() {
            break;
        }
        out.push(Field {
            name: name.to_owned(),
            ty: if array {
                format!("{shared}[]")
            } else {
                shared.clone()
            },
            annotations: annotations.clone(),
            start,
            end,
            name_start: start + from + name_start,
            name_end: start + from + bare.len(),
        });
    }
    out
}

fn parse_params(text: &str, masked: &str, start: usize, end: usize) -> Vec<Param> {
    let mut out = Vec::new();
    if start >= end {
        return out;
    }
    for part in split_spans(masked, start, end, ',') {
        if part.0 >= part.1 {
            continue;
        }
        let annotations = parse_annotations(text, masked, part.0, part.1);
        let mut cleaned = masked[part.0..part.1].to_owned();
        for a in &annotations {
            let from = a.start.saturating_sub(part.0);
            let to = a.end.saturating_sub(part.0).min(cleaned.len());
            if from < to {
                cleaned.replace_range(from..to, &" ".repeat(to - from));
            }
        }
        let cleaned = cleaned.trim_end();
        if cleaned.trim().is_empty() {
            continue;
        }
        let name_end = cleaned.len();
        let name_start = after_last(cleaned, |c| !(c.is_alphanumeric() || c == '_' || c == '$'));
        let name = &masked[part.0 + name_start..part.0 + name_end];
        if name.is_empty() {
            continue;
        }
        let mut ty = clean_type(&cleaned[..name_start]);
        ty = ty.trim_end_matches("...").trim().to_owned();
        out.push(Param {
            name: name.to_owned(),
            ty,
            annotations,
            start: part.0,
            end: part.1,
            name_start: part.0 + name_start,
            name_end: part.0 + name_end,
        });
    }
    out
}

fn split_spans(text: &str, start: usize, end: usize, sep: char) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut part = start;
    let mut i = start;
    while i < end {
        let ch = text[i..].chars().next().unwrap_or(' ');
        match ch {
            '(' | '<' | '[' => depth += 1,
            // Lambda 的 `->` 不是泛型闭合，否则深度会提前归零。
            '>' if !text[i..].starts_with("->") => depth -= 1,
            ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push((part, i));
                part = i + c.len_utf8();
            }
            _ => {}
        }
        i += ch.len_utf8();
    }
    out.push((part, end));
    out
}

pub fn split_top_level(text: &str, sep: char) -> Vec<&str> {
    split_spans(text, 0, text.len(), sep)
        .into_iter()
        .map(|(a, b)| &text[a..b])
        .collect()
}

fn parse_annotations(text: &str, masked: &str, start: usize, end: usize) -> Vec<Annotation> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        let Some(at) = masked[i..end].find('@') else {
            break;
        };
        let at = i + at;
        if masked[..at].trim_end().ends_with("//") {
            break;
        }
        let (name, mut after) = qualified_ident(masked, skip_ws(masked, at + 1));
        if name.is_empty() || name == "interface" {
            i = at + 1;
            continue;
        }
        let mut ann_end = after;
        let ws = skip_ws(masked, after);
        if ws < end
            && masked[ws..].starts_with('(')
            && let Some(close) = find_matching(masked, ws, '(', ')')
        {
            ann_end = (close + 1).min(end);
            after = ws + 1;
        }
        out.push(Annotation {
            name,
            // 保留括号内的原文，不能把闭括号纳入注解值。
            args: text[after.min(end)..ann_end.saturating_sub(usize::from(ann_end > after))]
                .to_owned(),
            start: at,
            end: ann_end,
        });
        i = ann_end.max(at + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
package com.example.mapper;

import com.baomidou.mybatisplus.core.mapper.BaseMapper;
import org.apache.ibatis.annotations.*;

@Mapper
public interface UserMapper extends BaseMapper<User> {
    @Select("select * from user where id = #{id}")
    User selectById(@Param("id") Long id);

    List<User> findByUsernameAndStatus(String username, Integer status);
}
"#;

    #[test]
    fn parses_mapper_methods_and_annotations() {
        let ty = parse_java(SRC).unwrap();
        assert_eq!(ty.fqn, "com.example.mapper.UserMapper");
        assert!(ty.is_mapper());
        assert_eq!(ty.base_mapper_entity.as_deref(), Some("User"));
        assert_eq!(ty.methods.len(), 2);
        let m = &ty.methods[1];
        assert_eq!(m.name, "findByUsernameAndStatus");
        assert_eq!(m.params.len(), 2);
        assert_eq!(m.params[0].name, "username");
    }

    #[test]
    fn parses_entity_fields() {
        let src = r#"
package com.example.entity;
import com.baomidou.mybatisplus.annotation.*;
@TableName("sys_user")
public class User {
    @TableId
    private Long id;
    @TableField("user_name")
    private String username;
}
"#;
        let ty = parse_java(src).unwrap();
        assert_eq!(ty.table_name().as_deref(), Some("sys_user"));
        assert_eq!(ty.fields.len(), 2);
        assert_eq!(ty.fields[1].name, "username");
    }

    #[test]
    fn an_array_of_sql_lines_is_not_a_method_body() {
        let java = parse_java("interface M {\n  @Select({\"<script>\", \"select 1\"})\n  int a(@Param(\"x\") Long x);\n  @SelectProvider(type = P.class, method = \"q\")\n  int b();\n  int c();\n}")
            .unwrap();
        let found: Vec<_> = java
            .methods
            .iter()
            .map(|m| (m.name.as_str(), m.is_abstract(), m.has_annotation_sql()))
            .collect();
        assert_eq!(
            found,
            [("a", true, true), ("b", true, true), ("c", true, false)]
        );
        assert_eq!(java.methods[0].params[0].binding(), "x");
        assert_eq!(java.methods[0].params[0].ty, "Long");
    }

    #[test]
    fn an_annotated_field_keeps_a_clean_type() {
        let java = parse_java(
            "class A {\n  @TableId(\"pk\")\n  private Long id;\n  @Resource\n  private B b;\n}",
        )
        .unwrap();
        let types: Vec<_> = java.fields.iter().map(|f| f.ty.as_str()).collect();
        assert_eq!(types, ["Long", "B"]);
    }

    #[test]
    fn treats_lambda_field_initializer_as_field() {
        // Lambda 的 `-> {` 曾被当成方法声明，导致参数区间倒置并 panic。
        let src = r#"
package com.example;

public class ExecManage {
    private final ExecutorService reader = Executors.newFixedThreadPool(4, r -> {
        Thread thread = new Thread(r, "reader");
        thread.setDaemon(true);
        return thread;
    });

    private String name;
}
"#;
        let ty = parse_java(src).unwrap();
        assert_eq!(ty.methods.len(), 0);
        assert_eq!(ty.fields.len(), 2);
        assert_eq!(ty.fields[0].name, "reader");
        assert_eq!(ty.fields[1].name, "name");
    }

    #[test]
    fn keeps_methods_with_generic_params() {
        let src = r#"
package com.example;

public class Holder {
    public java.util.Map<String, java.util.List<Integer>> group(
            java.util.Map<String, Integer> input, String key) {
        return null;
    }
}
"#;
        let ty = parse_java(src).unwrap();
        assert_eq!(ty.methods.len(), 1);
        assert_eq!(ty.methods[0].name, "group");
        assert_eq!(ty.methods[0].params.len(), 2);
        assert_eq!(ty.methods[0].params[1].name, "key");
    }

    #[test]
    fn an_annotation_value_is_found_by_its_key() {
        let value = |args: &str| {
            Annotation {
                args: args.into(),
                ..Default::default()
            }
            .value()
            .map(str::to_owned)
        };
        assert_eq!(value("\"a\"").as_deref(), Some("a"));
        assert_eq!(value("\"a = b, c\"").as_deref(), Some("a = b, c"));
        assert_eq!(
            value("autoResultMap = true, value = \"t\"").as_deref(),
            Some("t")
        );
        assert_eq!(value("name = \"c\", length = 3").as_deref(), Some("c"));
        assert_eq!(value("fill = FieldFill.INSERT"), None);
        assert_eq!(value("type = IdType.AUTO"), None);
        assert_eq!(value(""), None);
    }

    #[test]
    fn the_mapped_entity_of_common_base_mappers() {
        for (parent, entity) in [
            ("BaseMapper<User>", Some("User")),
            ("BaseMapper <a.b.User>", Some("User")),
            ("BaseMapperX<User>", Some("User")),
            ("BaseMapperPlus<User, UserVo>", Some("User")),
            ("BaseMapperPlus<UserMapper, User, UserVo>", Some("User")),
            (
                "Other<Map<String, Long>>, MPJBaseMapper<User>",
                Some("User"),
            ),
            ("Other<User>", None),
        ] {
            let java = parse_java(&format!("interface UserMapper extends {parent} {{}}")).unwrap();
            assert_eq!(java.base_mapper_entity.as_deref(), entity, "{parent}");
        }
    }

    #[test]
    fn type_headers_are_read_in_full() {
        let java = parse_java(
            "package a;\nimport b.*;\nimport static c.D.e;\nimport  f.G ;\n@A({\"x\"})\n@TableName(\"t\")\npublic class User<T extends Number> extends b.Base<T> implements I<T>, J {}",
        )
        .unwrap();
        assert_eq!(java.superclass.as_deref(), Some("b.Base"));
        assert_eq!(java.supertypes, ["Base", "I", "J"]);
        assert_eq!(java.imports, ["b.*", "f.G"]);
        assert_eq!(java.table_name().as_deref(), Some("t"));
    }

    #[test]
    fn only_real_fields_are_fields() {
        let java = parse_java(
            "class User {\n  private Long id;\n  @NotNull\n  private String a, b = \"x, y\", c[];\n  static { int z = 0; }\n  { int y; }\n  @JsonInclude(X.Y)\n  public enum Status { A, B }\n  static class Inner { int x; }\n  record Pair(int l) {}\n  private Map<String, Long> map = new HashMap<>() {{ put(\"a\", 1L); }};\n  void run() {}\n}",
        )
        .unwrap();
        let fields: Vec<_> = java
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.ty.as_str()))
            .collect();
        assert_eq!(
            fields,
            [
                ("id", "Long"),
                ("a", "String"),
                ("b", "String"),
                ("c", "String[]"),
                ("map", "Map<String, Long>"),
            ]
        );
        assert_eq!(java.methods.len(), 1);
    }

    #[test]
    fn record_components_are_fields() {
        let java = parse_java(
            "public record Dto(Long id, @Size({1, 2}) String name) implements I { static int n; }",
        )
        .unwrap();
        let names: Vec<_> = java.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "name", "n"]);
        assert_eq!(java.supertypes, ["I"]);
        let java =
            parse_java("public record Dto(Long id) {\n  public Dto {\n    check(id);\n  }\n}")
                .unwrap();
        assert_eq!(java.fields.len(), 1, "紧凑构造器不是字段");
    }

    #[test]
    fn the_strings_of_an_annotation_value_are_located() {
        let text = "interface M {\n  @Select(value = {\"a \\\"b\\\"\" + \"c\", /* \"x\" */ \"\"\"\n  d \"e\"\n  \"\"\"}, databaseId = \"mysql\")\n  int a();\n  @Select(\"中\") int b();\n  @Select int c();\n}";
        let java = parse_java(text).unwrap();
        let literals = |method: usize| -> Vec<&str> {
            java.methods[method].annotations[0]
                .value_literals()
                .into_iter()
                .map(|(start, end)| &text[start..end])
                .collect()
        };
        assert_eq!(literals(0), ["a \\\"b\\\"", "c", "\n  d \"e\"\n  "]);
        assert_eq!(literals(1), ["中"]);
        assert!(literals(2).is_empty());
    }

    #[test]
    fn parameters_mybatis_keeps_for_itself_do_not_count() {
        let java = parse_java("interface M {\n  int a(Query q, RowBounds r);\n  int b(Query q, Page<User> p);\n  int c(@Param(\"q\") Query q);\n  int d(@Param(Constants.WRAPPER) Wrapper<User> w, @Param(X.Y) Long y);\n}").unwrap();
        let only: Vec<_> = java
            .methods
            .iter()
            .map(|m| m.only_param().is_some())
            .collect();
        assert_eq!(only, [true, false, false, false]);
        let last = &java.methods[3].params;
        assert_eq!(last[0].binding(), "ew");
        assert!(!last[0].has_unknown_binding() && last[1].has_unknown_binding());
    }

    #[test]
    fn mappers_of_other_frameworks_are_not_mybatis() {
        for source in [
            "package a.mapper;\nimport org.mapstruct.Mapper;\n@Mapper\npublic interface UserMapper {}",
            "package a.mapper;\nimport org.mapstruct.Mapper;\n@Mapper\npublic interface UserMapper extends BaseMapper<UserDto, User> {}",
            "package a.dao;\npublic interface UserDao extends JpaRepository<User, Long> {}",
        ] {
            assert!(!parse_java(source).unwrap().is_mapper(), "{source}");
        }
        for source in [
            "package a.mapper;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface UserMapper {}",
            "package a.dao;\npublic interface UserDao {}",
        ] {
            assert!(parse_java(source).unwrap().is_mapper(), "{source}");
        }
    }
}
