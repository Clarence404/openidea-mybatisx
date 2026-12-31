//! Mapper XML 解析：namespace、增删改查语句、动态标签和参数占位符。
use crate::syntax::text::snake_to_camel;

#[derive(Clone, Debug, Default)]
pub struct XmlAttribute {
    pub name: String,
    pub value: String,
    pub value_start: usize,
    pub value_end: usize,
}

#[derive(Clone, Debug, Default)]
pub struct XmlNode {
    pub tag: String,
    pub attrs: Vec<XmlAttribute>,
    pub start: usize,
    pub end: usize,
    /// 标签名起始位置，保留给后续按标签名定位的跳转使用。
    #[allow(dead_code)]
    pub name_start: usize,
    pub name_end: usize,
    /// 自闭合标签（`<select id="x"/>`）没有子节点。
    #[allow(dead_code)]
    pub self_closing: bool,
    pub children: Vec<XmlNode>,
}

impl XmlNode {
    pub fn attr(&self, name: &str) -> Option<&XmlAttribute> {
        self.attrs.iter().find(|a| a.name == name)
    }

    pub fn attr_value(&self, name: &str) -> Option<&str> {
        self.attr(name).map(|a| a.value.as_str())
    }
}

#[derive(Clone, Debug, Default)]
pub struct MapperXml {
    pub namespace: Option<String>,
    pub namespace_start: usize,
    pub namespace_end: usize,
    pub statements: Vec<XmlNode>,
    /// `<sql id="...">` 片段，供动态 SQL 的 `<include>` 展开。
    pub fragments: Vec<XmlNode>,
    pub result_maps: Vec<XmlNode>,
}

impl MapperXml {
    pub fn statement(&self, id: &str) -> Option<&XmlNode> {
        self.statements
            .iter()
            .find(|s| s.attr_value("id") == Some(id))
    }

    /// 带 `id`、能被别处引用的标签。
    pub fn targets(&self, kind: RefKind) -> &[XmlNode] {
        match kind {
            RefKind::Statement => &self.statements,
            RefKind::ResultMap => &self.result_maps,
            RefKind::Fragment => &self.fragments,
        }
    }

    /// 文件里有没有带这个 id 的标签。
    pub fn defines(&self, kind: RefKind, id: &str) -> bool {
        let mut nodes = self.targets(kind).iter();
        nodes.any(|node| node.attr_value("id") == Some(id))
    }

    fn top_level(&self) -> impl Iterator<Item = &XmlNode> {
        let nodes = [&self.statements, &self.fragments, &self.result_maps];
        nodes.into_iter().flatten()
    }

    /// 按 id 引用语句、resultMap 和 `<sql>` 的全部属性。
    pub fn references(&self) -> Vec<Reference<'_>> {
        let mut out = Vec::new();
        for node in self.top_level() {
            Reference::collect(node, &mut out);
        }
        out
    }

    /// 每条语句（片段、resultMap）用到的标签和「在这里用到」的位置，从被用到的标签往回跳时用。
    /// 同一条语句几次用到同一个只算一处。
    ///
    /// 位置在语句自己的 id 里：选择列表显示那里的单词，列出来的就是各条语句，而不是一排相同的片段名。
    /// 用到的几个标签各占一个字符，因为宿主改名时把指向同一位置的当成同一个名字，会一起改掉。
    pub fn uses(&self) -> Vec<(Reference<'_>, usize)> {
        let mut out = Vec::new();
        for node in self.top_level() {
            let mut references = Vec::new();
            Reference::collect(node, &mut references);
            let mut places = node.attr("id").into_iter().flat_map(|id| {
                let chars = id.value.char_indices();
                chars.map(move |(at, _)| id.value_start + at)
            });
            let first = out.len();
            for reference in references {
                let same = |(r, _): &(Reference, usize)| r.names_same(&reference);
                if !out[first..].iter().any(same) {
                    let at = places.next().unwrap_or(reference.id_start);
                    out.push((reference, at));
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RefKind {
    Statement,
    ResultMap,
    Fragment,
}

impl RefKind {
    pub const ALL: [Self; 3] = [Self::Statement, Self::ResultMap, Self::Fragment];
}

fn reference_kind(tag: &str, attr: &str) -> Option<RefKind> {
    match (tag, attr) {
        ("association" | "collection" | "arg" | "idArg", "select") => Some(RefKind::Statement),
        ("select" | "association" | "collection" | "case" | "arg" | "idArg", "resultMap")
        | ("resultMap", "extends") => Some(RefKind::ResultMap),
        ("include", "refid") => Some(RefKind::Fragment),
        _ => None,
    }
}

/// `select="a.UserMapper.findRoles"` 这样的引用；不写 namespace 时指当前文件的。
#[derive(Clone, Debug, PartialEq)]
pub struct Reference<'a> {
    pub kind: RefKind,
    pub namespace: Option<&'a str>,
    pub id: &'a str,
    pub start: usize,
    /// id 的起点，在 namespace 之后。
    pub id_start: usize,
    pub end: usize,
}

impl<'a> Reference<'a> {
    fn collect(node: &'a XmlNode, out: &mut Vec<Self>) {
        for attr in &node.attrs {
            if let Some(kind) = reference_kind(&node.tag, &attr.name) {
                Self::read(kind, attr, out);
            }
        }
        for child in &node.children {
            Self::collect(child, out);
        }
    }

    fn names_same(&self, other: &Self) -> bool {
        (self.kind, self.namespace, self.id) == (other.kind, other.namespace, other.id)
    }

    fn read(kind: RefKind, attr: &'a XmlAttribute, out: &mut Vec<Self>) {
        let mut at = attr.value_start;
        // 多个结果集时是 `resultMap="a,b"`。
        for part in attr.value.split(',') {
            let text = part.trim();
            let start = at + (part.len() - part.trim_start().len());
            at += part.len() + 1;
            // `${alias}` 要到运行时才知道是哪个。
            if text.is_empty() || text.contains('$') {
                continue;
            }
            let (namespace, id) = match text.rsplit_once('.') {
                Some((namespace, id)) => (Some(namespace), id),
                None => (None, text),
            };
            out.push(Self {
                kind,
                namespace,
                id,
                start,
                id_start: start + text.len() - id.len(),
                end: start + text.len(),
            });
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParamRef {
    /// `#` 或 `$`，区分预编译占位符与字符串替换。
    #[allow(dead_code)]
    pub kind: char,
    /// 去掉 `#{}`/`${}` 和 `,jdbcType=...` 后的表达式
    pub expr: String,
    pub start: usize,
    pub end: usize,
    pub expr_start: usize,
    pub expr_end: usize,
}

/// 只解析光标所在的开始标签，避免为一次跳转递归解析整份 Mapper XML。
pub fn class_name_at(text: &str, byte: usize) -> Option<&str> {
    if byte >= text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let open = text[..byte].rfind('<')?;
    if text[open..byte].contains('>') {
        return None;
    }
    if text[open..].starts_with("<!--") || text[open..].starts_with("</") {
        return None;
    }
    let fragment = &text[open + 1..];
    let tag_end = fragment.find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')?;
    let tag = &fragment[..tag_end];
    let allowed = match tag {
        "resultMap" | "parameterMap" | "collection" | "association" => {
            &["type", "ofType", "javaType", "typeHandler"][..]
        }
        "select" | "insert" | "update" | "delete" => &["resultType", "parameterType"][..],
        "result" | "id" => &["javaType", "typeHandler"][..],
        "selectKey" | "cache" => &["class"][..],
        _ => return None,
    };
    let mut cursor = open + 1 + tag_end;
    while cursor < text.len() {
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if text[cursor..].starts_with('>') || text[cursor..].starts_with('/') {
            break;
        }
        let name_start = cursor;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == ':')
            .map(char::len_utf8)
            .sum::<usize>();
        if cursor == name_start {
            return None;
        }
        let name = &text[name_start..cursor];
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if !text[cursor..].starts_with('=') {
            continue;
        }
        cursor += 1;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        let quote = text[cursor..].chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let start = cursor + 1;
        let end = start + text[start..].find(quote)?;
        cursor = end + 1;
        if !allowed.contains(&name) || byte < start || byte >= end {
            continue;
        }
        let value = &text[start..end];
        let trimmed = value.trim_start();
        let top = trimmed.split('<').next()?.trim_end();
        let top_start = start + value.len() - trimmed.len();
        if byte < top_start || byte >= top_start + top.len() || top.is_empty() {
            return None;
        }
        if !top
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$' || ch == '.')
            || matches!(
                top,
                "map"
                    | "list"
                    | "collection"
                    | "_parameter"
                    | "string"
                    | "int"
                    | "long"
                    | "boolean"
            )
        {
            return None;
        }
        return Some(top);
    }
    None
}

/// 光标所在的 `column="..."` 属性值（用于跳转到实体字段）。
pub fn column_at(text: &str, byte: usize) -> Option<&str> {
    if byte >= text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let open = text[..byte].rfind('<')?;
    if text[open..byte].contains('>')
        || text[open..].starts_with("<!--")
        || text[open..].starts_with("</")
    {
        return None;
    }
    let fragment = &text[open + 1..];
    let tag_end = fragment.find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')?;
    let tag = &fragment[..tag_end];
    if !matches!(tag, "result" | "id" | "resultMap") {
        return None;
    }
    let mut cursor = open + 1 + tag_end;
    while cursor < text.len() {
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if text[cursor..].starts_with('>') || text[cursor..].starts_with('/') {
            break;
        }
        let name_start = cursor;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == ':')
            .map(char::len_utf8)
            .sum::<usize>();
        if cursor == name_start {
            return None;
        }
        let name = &text[name_start..cursor];
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if !text[cursor..].starts_with('=') {
            continue;
        }
        cursor += 1;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        let quote = text[cursor..].chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let start = cursor + 1;
        let end = start + text[start..].find(quote)?;
        cursor = end + 1;
        if name != "column" || byte < start || byte >= end {
            continue;
        }
        return Some(&text[start..end]);
    }
    None
}

pub fn parse_mapper(text: &str) -> Option<MapperXml> {
    let (root, _) = parse_node(text, 0, None)?;
    if root.tag != "mapper" {
        return None;
    }
    let namespace = root.attr("namespace").cloned();
    let namespace_start = namespace.as_ref().map_or(0, |a| a.value_start);
    let namespace_end = namespace.as_ref().map_or(0, |a| a.value_end);
    let mut out = MapperXml {
        namespace: namespace.map(|a| a.value),
        namespace_start,
        namespace_end,
        ..MapperXml::default()
    };
    for node in root.children {
        match node.tag.as_str() {
            "select" | "insert" | "update" | "delete" => out.statements.push(node),
            "sql" => out.fragments.push(node),
            "resultMap" => out.result_maps.push(node),
            _ => {}
        }
    }
    Some(out)
}

/// 光标所在的属性值：限制在指定标签与属性名上，避免误跳。
pub fn attr_value_at<'a>(
    text: &'a str,
    byte: usize,
    tags: &[&str],
    attr_name: &str,
) -> Option<&'a str> {
    if byte >= text.len() || !text.is_char_boundary(byte) {
        return None;
    }
    let open = text[..byte].rfind('<')?;
    if text[open..byte].contains('>')
        || text[open..].starts_with("<!--")
        || text[open..].starts_with("</")
    {
        return None;
    }
    let fragment = &text[open + 1..];
    let tag_end = fragment.find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')?;
    let tag = &fragment[..tag_end];
    if !tags.contains(&tag) {
        return None;
    }
    let mut cursor = open + 1 + tag_end;
    while cursor < text.len() {
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if text[cursor..].starts_with('>') || text[cursor..].starts_with('/') {
            break;
        }
        let name_start = cursor;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == ':')
            .map(char::len_utf8)
            .sum::<usize>();
        if cursor == name_start {
            return None;
        }
        let name = &text[name_start..cursor];
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if !text[cursor..].starts_with('=') {
            continue;
        }
        cursor += 1;
        cursor += text[cursor..]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        let quote = text[cursor..].chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let start = cursor + 1;
        let end = start + text[start..].find(quote)?;
        cursor = end + 1;
        if name != attr_name || byte < start || byte >= end {
            continue;
        }
        return Some(&text[start..end]);
    }
    None
}

/// 光标所在 `property="..."` 属性值（result / id / association / collection）。
pub fn property_at(text: &str, byte: usize) -> Option<&str> {
    attr_value_at(
        text,
        byte,
        &["result", "id", "association", "collection"],
        "property",
    )
}

/// 光标所在的 `<resultMap>` 和它里面嵌套的一层对象。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectScope<'a> {
    /// 在外层对象里的属性名。
    pub property: Option<&'a str>,
    /// 写明的类型。`<association>` 常不写，要按外层属性的类型来推。
    pub ty: Option<&'a str>,
}

/// 光标处的 `<result>` 属于哪个对象，由外到内；不在 `<resultMap>` 里时为空。
pub fn object_scopes(text: &str, byte: usize) -> Vec<ObjectScope<'_>> {
    let Some(start) = last_open_tag(text, byte, &["resultMap"]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = start;
    while let Some(open) = text[at..byte].find('<').map(|i| at + i) {
        let rest = &text[open..];
        if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(byte, |i| open + i + 3).min(byte);
            continue;
        }
        let Some(end) = tag_end(&rest[1..]).map(|i| open + 1 + i) else {
            break;
        };
        // 光标还在这个标签里：`<association property="|">` 的属性属于外层对象。
        if end >= byte {
            break;
        }
        at = end + 1;
        let tag = &text[open + 1..end];
        let name = tag.trim_start_matches('/');
        let name = name
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let ty = match name {
            "resultMap" => "type",
            "association" => "javaType",
            "collection" => "ofType",
            "case" => "resultType",
            _ => continue,
        };
        if tag.starts_with('/') {
            out.pop();
        } else if !tag.ends_with('/') {
            out.push(ObjectScope {
                property: attribute(tag, "property"),
                ty: attribute(tag, ty),
            });
        }
    }
    out
}

/// 光标前最近的、名字在 `names` 里的开始标签；`<select` 不会认成 `<selectKey`。
pub fn last_open_tag(text: &str, byte: usize, names: &[&str]) -> Option<usize> {
    text[..byte.min(text.len())]
        .rmatch_indices('<')
        .map(|(at, _)| at)
        .find(|&at| {
            names.iter().any(|name| {
                text[at + 1..]
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
            })
        })
}

/// 标签里 `>` 的位置，引号里的不算；`tag` 从标签名开始。
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in tag.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            // 属性值里不能有 `<`：引号没写完，按最近的 `>` 算。
            (Some(_), '<') => break,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(at),
            _ => {}
        }
    }
    tag.find('>')
}

/// 开始标签和结束标签之间的内容，去掉注释。
pub fn body_without_comments(text: &str, node: &XmlNode) -> String {
    let whole = &text[node.start..node.end];
    let start = tag_end(&whole[1..]).map_or(whole.len(), |i| i + 2);
    let end = whole.rfind("</").unwrap_or(whole.len()).max(start);
    let mut out = String::new();
    let mut rest = &whole[start..end];
    while let Some((before, comment)) = rest.split_once("<!--") {
        out.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    out + rest
}

/// 标签之间的 SQL 文本；标签、注释和 CDATA 的边界不算。
pub fn sql_ranges(body: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let rest = &body[at..];
        if let Some(inner) = rest.strip_prefix("<![CDATA[") {
            let from = at + "<![CDATA[".len();
            let len = inner.find("]]>").unwrap_or(inner.len());
            out.push((from, from + len));
            at = (from + len + 3).min(body.len());
        } else if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(body.len(), |i| at + i + 3);
        } else if let Some(tag) = rest.strip_prefix('<') {
            at = tag_end(tag).map_or(body.len(), |i| at + i + 2);
        } else {
            let end = rest.find('<').map_or(body.len(), |i| at + i);
            out.push((at, end));
            at = end;
        }
    }
    out.retain(|&(start, end)| !body[start..end].trim().is_empty());
    out
}

fn parse_node(text: &str, from: usize, expected: Option<&str>) -> Option<(XmlNode, usize)> {
    let mut i = from;
    while i < text.len() {
        let open = text[i..].find('<')? + i;
        if text[open..].starts_with("<!--") {
            let end = text[open + 4..].find("-->").map(|e| open + 4 + e + 3)?;
            i = end;
            continue;
        }
        if text[open..].starts_with("<![CDATA[") {
            // CDATA 内可能出现 `>` 和 `<`，必须整体跳过到结束标记。
            let end = text[open + 9..].find("]]>").map(|e| open + 9 + e + 3)?;
            i = end;
            continue;
        }
        if text[open..].starts_with("<?") || text[open..].starts_with("<!") {
            let end = text[open..].find('>').map(|e| open + e + 1)?;
            i = end;
            continue;
        }
        if text[open..].starts_with("</") {
            let end = text[open..].find('>').map(|e| open + e + 1)?;
            return Some((XmlNode::default(), end));
        }
        let mut j = open + 1;
        let name_start = j;
        while j < text.len() {
            let ch = text[j..].chars().next()?;
            if ch.is_whitespace() || ch == '>' || ch == '/' {
                break;
            }
            j += ch.len_utf8();
        }
        let tag = text[name_start..j].to_owned();
        let name_end = j;
        let mut attrs = Vec::new();
        let mut self_closing = false;
        while j < text.len() {
            j = skip_xml_ws(text, j);
            if text[j..].starts_with("/>") {
                self_closing = true;
                j += 2;
                break;
            }
            if text[j..].starts_with('>') {
                j += 1;
                break;
            }
            let attr_start = j;
            while j < text.len() {
                let ch = text[j..].chars().next()?;
                if ch.is_whitespace() || ch == '=' || ch == '>' {
                    break;
                }
                j += ch.len_utf8();
            }
            let attr_name = text[attr_start..j].to_owned();
            j = skip_xml_ws(text, j);
            if !text[j..].starts_with('=') {
                if attr_name.is_empty() {
                    j += 1;
                    continue;
                }
                continue;
            }
            j = skip_xml_ws(text, j + 1);
            let quote = text[j..].chars().next()?;
            if quote != '"' && quote != '\'' {
                continue;
            }
            let value_start = j + 1;
            let value_end = text[value_start..].find(quote).map(|e| value_start + e)?;
            let value = text[value_start..value_end].to_owned();
            j = value_end + 1;
            attrs.push(XmlAttribute {
                name: attr_name,
                value,
                value_start,
                value_end,
            });
        }
        let start = open;
        let mut children = Vec::new();
        let mut end = j;
        if !self_closing {
            loop {
                let (child, next) = parse_node(text, j, Some(&tag))?;
                if child.tag.is_empty() {
                    end = next;
                    break;
                }
                children.push(child);
                j = next;
            }
        }
        let node = XmlNode {
            tag,
            attrs,
            start,
            end,
            name_start,
            name_end,
            self_closing,
            children,
        };
        if expected.is_none() {
            return Some((node, end));
        }
        return Some((node, end));
    }
    None
}

fn skip_xml_ws(text: &str, mut i: usize) -> usize {
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap_or(' ');
        if !ch.is_whitespace() {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

/// 找出 XML 中的 `#{}` / `${}` 占位符；XML 注释里的不算。
pub fn param_refs(text: &str) -> Vec<ParamRef> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            i = text[i..].find("-->").map_or(bytes.len(), |end| i + end + 3);
            continue;
        }
        let kind = bytes[i] as char;
        if (kind == '#' || kind == '$') && bytes[i + 1] == b'{' {
            let expr_start = i + 2;
            if let Some(close) = text[expr_start..].find('}') {
                let expr_end = expr_start + close;
                let raw = text[expr_start..expr_end].trim();
                let expr = raw.split(',').next().unwrap_or(raw).trim().to_owned();
                out.push(ParamRef {
                    kind,
                    expr,
                    start: i,
                    end: expr_end + 1,
                    expr_start,
                    expr_end,
                });
                i = expr_end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `<if test="...">` 里的属性名。
pub fn test_identifiers(test: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let bytes = test.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = test[i..].chars().next().unwrap_or(' ');
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            let mut end = i;
            while end < test.len() {
                let c = test[end..].chars().next().unwrap_or(' ');
                if c.is_alphanumeric() || c == '_' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            let word = &test[start..end];
            let reserved = matches!(
                word,
                "and"
                    | "or"
                    | "not"
                    | "null"
                    | "true"
                    | "false"
                    | "eq"
                    | "ne"
                    | "gt"
                    | "lt"
                    | "ge"
                    | "le"
                    | "neq"
                    | "gte"
                    | "lte"
                    | "in"
                    | "instanceof"
            );
            if !reserved {
                out.push((word.to_owned(), start, end));
            }
            i = end;
            continue;
        }
        i += ch.len_utf8();
    }
    out
}

/// 语句内 `<foreach item index>` 与 `<bind name>` 声明的局部变量。
pub fn local_vars(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (tag, keys) in [("foreach", &["item", "index"][..]), ("bind", &["name"][..])] {
        for (tag, _) in tags(text, tag) {
            out.extend(
                keys.iter()
                    .filter_map(|key| attribute(tag, key))
                    .map(str::to_owned),
            );
        }
    }
    out
}

/// 开始标签里某个属性的值；`tag` 不含尖括号。
pub fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = tag[from..].find(name).map(|i| i + from) {
        let boundary = tag[..at].ends_with(|c: char| c.is_whitespace());
        let rest = tag[at + name.len()..].trim_start();
        if boundary && let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            return rest[1..].split(quote).next();
        }
        from = at + name.len();
    }
    None
}

/// 依次给出名为 `name` 的开始标签（不含尖括号）与标签之后的文本。
pub fn tags<'a>(xml: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut rest = xml;
    std::iter::from_fn(move || {
        loop {
            let at = rest.find('<')?;
            rest = &rest[at + 1..];
            let Some(tail) = rest.strip_prefix(name) else {
                continue;
            };
            if !tail.starts_with(|c: char| c.is_whitespace()) {
                continue;
            }
            let end = tag_end(rest)?;
            return Some((&rest[..end], &rest[end + 1..]));
        }
    })
}

pub fn column_to_property(name: &str) -> String {
    snake_to_camel(name, false)
}

pub fn node_body<'a>(source: &'a str, node: &XmlNode) -> &'a str {
    let Some(open_end) = opening_tag_end(source, node.start) else {
        return "";
    };
    let Some(close_start) = source[open_end..node.end]
        .rfind("</")
        .map(|offset| open_end + offset)
    else {
        return "";
    };
    &source[open_end..close_start]
}

pub fn opening_tag_end(source: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, ch) in source[start..].char_indices() {
        match quote {
            Some(expected) if ch == expected => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(start + offset + 1),
            None => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<mapper namespace="com.example.UserMapper">
    <select id="selectById" resultType="com.example.User">
        select * from user where id = #{id}
    </select>
    <update id="updateName">
        update user set name = #{name} where id = #{id}
    </update>
</mapper>"#;

    #[test]
    fn parses_statements() {
        let xml = parse_mapper(XML).unwrap();
        assert_eq!(xml.namespace.as_deref(), Some("com.example.UserMapper"));
        assert_eq!(xml.statements.len(), 2);
        assert_eq!(xml.statements[1].attr_value("id"), Some("updateName"));
    }

    #[test]
    fn placeholders_in_comments_are_ignored() {
        let refs = param_refs("a = #{a} <!-- 旧的 #{b} ${c} --> d = #{d} <!-- #{e}");
        let names: Vec<_> = refs.iter().map(|r| r.expr.as_str()).collect();
        assert_eq!(names, ["a", "d"]);
    }

    #[test]
    fn a_tag_ends_outside_its_quotes() {
        let xml = "<bind value=\"ids.size() > 0\" name=\"has\"/><bind name='b' value='1'/>";
        assert_eq!(local_vars(xml), ["has", "b"]);
        // 引号没写完时按最近的 `>` 算，不吞掉后面的标签。
        let xml = "<if test=\"a >\n<bind name=\"x\" value=\"1\"/>";
        assert_eq!(local_vars(xml), ["x"]);
    }

    #[test]
    fn nested_objects_are_known_from_outside_in() {
        let xml = "<resultMap id=\"old\" type=\"X\"/>\n<resultMap id=\"m\" type=\"User\">\n<!-- <association property=\"no\"> -->\n<association property=\"dept\"><result property=\"1\"/><collection property=\"roles\" ofType=\"Role\"><id property=\"2\"/></collection><result property=\"3\"/></association>\n<association property=\"shop\" select=\"s\"/>\n<result property=\"4\"/></resultMap><sql id=\"5\"/>";
        let at = |mark: &str| -> Vec<(Option<&str>, Option<&str>)> {
            object_scopes(xml, xml.find(&format!("\"{mark}\"")).unwrap() + 1)
                .into_iter()
                .map(|scope| (scope.property, scope.ty))
                .collect()
        };
        let user = (None, Some("User"));
        let dept = (Some("dept"), None);
        assert_eq!(at("1"), [user, dept]);
        assert_eq!(at("2"), [user, dept, (Some("roles"), Some("Role"))]);
        assert_eq!(at("3"), [user, dept]);
        assert_eq!(at("4"), [user]);
        assert_eq!(at("dept"), [user], "标签自己的属性属于外层");
        assert!(at("5").is_empty());
    }

    #[test]
    fn references_point_at_the_id_only() {
        let text = "<mapper namespace=\"a.M\"><resultMap id=\"m\" extends=\"b.N.base\"><collection property=\"x\" select=\"one\"/></resultMap><select id=\"s\" resultMap=\"m, n\">select <include refid=\"cols\"/><include refid=\"${dyn}\"/></select></mapper>";
        let xml = parse_mapper(text).unwrap();
        let found: Vec<_> = xml
            .references()
            .iter()
            .map(|r| (r.kind, r.namespace, &text[r.id_start..r.end]))
            .collect();
        assert_eq!(
            found,
            [
                (RefKind::ResultMap, None, "m"),
                (RefKind::ResultMap, None, "n"),
                (RefKind::Fragment, None, "cols"),
                (RefKind::ResultMap, Some("b.N"), "base"),
                (RefKind::Statement, None, "one"),
            ]
        );
    }

    #[test]
    fn finds_param_refs() {
        let refs = param_refs("select * from t where a=#{a} and b=${b}");
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].expr, "a");
        assert_eq!(refs[1].kind, '$');
    }
}
