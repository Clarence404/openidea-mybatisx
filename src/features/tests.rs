//! 编辑器功能的回归测试：检查、跳转、补全、改名、高亮和搜索。
use std::cell::Cell;

use openidea_plugin::indexing::DocumentIndexer;
use openidea_plugin::language_features::LanguageFeatures;
use openidea_plugin::mock::MockHost;
use openidea_plugin::providers::{Document, Providers, RenameProvider};
use openidea_plugin::search::SearchProvider;
use openidea_plugin::{Location, Position, Range, TextEdit, TextMatch, TextQuery, TextSearch};

use crate::features::inspections::{java_diagnostics, xml_diagnostics};
use crate::features::provider::FeatureProvider;
use crate::features::rename::MybatisRename;
use crate::project::paths::is_build_output;

/// 装好这些文件的项目；全文搜索和宿主一样在文件内容里找。
fn host(files: &[(&str, &str)]) -> MockHost {
    thread_local!(static HOSTS: Cell<u32> = const { Cell::new(0) });
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    // 搜索结果按 generation 缓存，同一个测试里换了项目就要换一个。
    HOSTS.set(HOSTS.get() + 1);
    for _ in 0..HOSTS.get() {
        mock.bump_project_generation("/p");
    }
    for (path, text) in files {
        mock.add_file(path, text);
    }
    let files: Vec<(String, String)> = files
        .iter()
        .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
        .collect();
    mock.on_search(move |query, limit| Ok(search(&files, query, limit as usize)));
    mock
}

fn search(files: &[(String, String)], query: &TextQuery, limit: usize) -> TextSearch {
    let mut out = TextSearch::default();
    for (path, text) in files {
        let included = query.include.iter().any(|glob| {
            let (dirs, name) = glob.rsplit_once('/').unwrap_or(("", glob));
            let dir = dirs.trim_start_matches("**").trim_end_matches("**");
            path.contains(dir) && path.ends_with(name.trim_start_matches('*'))
        });
        if !included {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            if !found(query, line) {
                continue;
            }
            if out.matches.len() == limit {
                out.limit_hit = true;
                return out;
            }
            let start = Position::new(number as u32, 0);
            out.matches.push(TextMatch {
                location: Location {
                    path: path.clone(),
                    range: Range::new(start, start),
                },
                line: line.to_owned(),
            });
        }
    }
    out
}

/// 插件用到的几种正则：`词\w*\s*\(`、`id\s*=…词`、`namespace\s*=…`。
fn found(query: &TextQuery, line: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let line = if query.case_sensitive {
        line.to_owned()
    } else {
        line.to_lowercase()
    };
    if !query.regex {
        return line.match_indices(&query.pattern).any(|(at, text)| {
            !query.whole_word
                || !line[..at].ends_with(word) && !line[at + text.len()..].starts_with(word)
        });
    }
    if let Some(name) = query.pattern.strip_suffix(r"\w*\s*\(") {
        return line.match_indices(name).any(|(at, _)| {
            let rest = line[at + name.len()..].trim_start_matches(word);
            rest.trim_start().starts_with('(')
        });
    }
    match query.pattern.split_once("[^\"']*") {
        Some((_, name)) => line.contains("id=\"") && line.contains(name),
        None => line.contains("namespace="),
    }
}

fn doc(path: &str, text: &str) -> Document {
    let language = if path.ends_with(".xml") {
        "xml"
    } else {
        "java"
    };
    Document {
        path: path.into(),
        language: language.into(),
        version: 1,
        text: text.into(),
    }
}

/// `mark` 之后第一个 `word` 里的光标。
fn caret(text: &str, mark: &str, word: &str) -> Position {
    let from = text.find(mark).unwrap();
    let at = from + text[from..].find(word).unwrap() + 1;
    crate::syntax::text::range(text, at, at).start
}

fn apply(source: &str, edits: &[TextEdit]) -> String {
    let offset = |at| openidea_plugin::text::offset(source, at).unwrap();
    let mut spans: Vec<_> = edits
        .iter()
        .map(|e| (offset(e.range.start), offset(e.range.end), e.text.as_str()))
        .collect();
    spans.sort();
    let mut out = source.to_owned();
    for (start, end, text) in spans.into_iter().rev() {
        out.replace_range(start..end, text);
    }
    out
}

const JAVA: &str = "/p/a/UserMapper.java";
const XML: &str = "/p/r/UserMapper.xml";

fn mapper(body: &str) -> String {
    format!("package a;\npublic interface UserMapper {{\n{body}\n}}")
}

fn mapper_xml(body: &str) -> String {
    format!("<mapper namespace=\"a.UserMapper\">\n{body}\n</mapper>")
}

/// XML 检查报告的代码和标出的文字。
fn xml_findings(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let _host = host(files);
    let (path, text) = files.iter().find(|(path, _)| *path == XML).unwrap();
    let offset = |at| openidea_plugin::text::offset(text, at).unwrap();
    xml_diagnostics(&doc(path, text))
        .into_iter()
        .map(|d| {
            let marked = &text[offset(d.range.start)..offset(d.range.end)];
            let code = d.code.unwrap_or_default();
            (code.replace("mybatisx.", ""), marked.to_owned())
        })
        .collect()
}

fn java_findings(files: &[(&str, &str)]) -> Vec<String> {
    let _host = host(files);
    java_diagnostics(&doc(files[0].0, files[0].1))
        .into_iter()
        .map(|d| d.message)
        .collect()
}

// ---------------------------------------------------------------- 检查

#[test]
fn a_statement_used_elsewhere_needs_no_method() {
    let java = mapper("  @Many(select = \"a.UserMapper.byAnnotation\")\n  User one(Long id);");
    let xml = mapper_xml(
        "<resultMap id=\"m\" type=\"a.User\">\n<collection property=\"roles\" select=\"rolesOf\"/>\n</resultMap>\n<select id=\"rolesOf\">SELECT 1</select>\n<select id=\"one\">SELECT 1</select>\n<select id=\"one_COUNT\">SELECT 1</select>\n<select id=\"other_COUNT\">SELECT 1</select>\n<select id=\"byAnnotation\">SELECT 1</select>\n<select id=\"bySession\">SELECT 1</select>\n<select id=\"byOther\">SELECT 1</select>\n<select id=\"byOthe\">SELECT 1</select>",
    );
    let service =
        "package a;\nclass S { void f() { session.selectList(\"a.UserMapper.bySession\"); } }";
    let other = "<mapper namespace=\"a.DeptMapper\"><resultMap id=\"d\" type=\"X\"><association property=\"u\" select=\"a.UserMapper.byOther\"/></resultMap></mapper>";
    let found = xml_findings(&[
        (JAVA, &java),
        (XML, &xml),
        ("/p/a/S.java", service),
        ("/p/r/DeptMapper.xml", other),
    ]);
    let orphan = |id: &str| ("statement-method".to_owned(), id.to_owned());
    assert_eq!(found, [orphan("other_COUNT"), orphan("byOthe")]);
}

#[test]
fn inherited_methods_count() {
    let own = "package a;\nimport a.base.CommonMapper;\npublic interface UserMapper extends CommonMapper<User> {}";
    let common = "package a.base;\npublic interface CommonMapper<T> extends BaseMapper<T> {\n  int insertBatch(@Param(\"rows\") List<T> rows);\n}";
    let xml = mapper_xml(
        "<insert id=\"insertBatch\">INSERT #{rows} #{x}</insert>\n<select id=\"selectById\">SELECT 1</select>\n<select id=\"selectByIdd\">SELECT 1</select>",
    );
    let found = xml_findings(&[
        (JAVA, own),
        ("/p/a/base/CommonMapper.java", common),
        (XML, &xml),
    ]);
    assert_eq!(
        found,
        [
            ("statement-method".to_owned(), "selectByIdd".to_owned()),
            ("param".to_owned(), "x".to_owned()),
        ]
    );
    // 父接口在别的 jar 里：不知道有哪些方法，不能说没有。
    let own =
        "package a;\nimport lib.LibMapper;\npublic interface UserMapper extends LibMapper<User> {}";
    assert!(xml_findings(&[(JAVA, own), (XML, &xml)]).is_empty());
}

#[test]
fn a_method_with_a_statement_in_any_xml_is_complete() {
    let java = mapper("  int gen();\n  int custom();\n  int none();");
    let gen_xml = mapper_xml("<select id=\"gen\">SELECT 1</select>");
    let ext_xml = mapper_xml("<select id=\"custom\">SELECT 1</select>");
    let files = [
        (JAVA, java.as_str()),
        (XML, gen_xml.as_str()),
        ("/p/r/ext/UserMapperExt.xml", ext_xml.as_str()),
    ];
    let found = java_findings(&files);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("none"));
    // 生成语句的操作也只给缺的那个。
    let _host = host(&files);
    let actions = |name: &str| {
        let at = caret(&java, name, name);
        let mut found = FeatureProvider.code_actions(&doc(JAVA, &java), Range::new(at, at));
        found.retain(|a| a.data.as_deref() == Some(&format!("generate-xml:{name}")));
        found.len()
    };
    assert_eq!((actions("custom"), actions("none")), (0, 1));
}

#[test]
fn a_half_written_xml_does_not_make_every_method_incomplete() {
    let java = mapper("  int a();");
    let xml = "<mapper namespace=\"a.UserMapper\">\n<select id=\"a\">SELECT 1 <if test=\"x";
    assert!(java_findings(&[(JAVA, &java), (XML, xml)]).is_empty());
}

/// MyBatis-Plus 给每个 Mapper 注入内置方法，接口为了加注解重新声明一遍时不用写 SQL。
#[test]
fn a_redeclared_built_in_method_needs_no_sql() {
    let methods = "  @Override\n  @DataPermission\n  int updateById(@Param(\"et\") User user);\n  int mine();";
    let import = "import com.baomidou.mybatisplus.core.mapper.BaseMapper;";
    let interface = |import: &str, parent: &str| {
        format!(
            "package a;\n{import}\npublic interface UserMapper extends {parent} {{\n{methods}\n}}"
        )
    };
    let plus = (
        "/p/a/BaseMapperPlus.java",
        "package a;\nimport com.baomidou.mybatisplus.core.mapper.BaseMapper;\npublic interface BaseMapperPlus<T, V> extends BaseMapper<T> {\n  List<V> listVo();\n}",
    );
    for java in [
        interface(import, "BaseMapper<User>"),
        interface("", "BaseMapperPlus<User, UserVo>"),
        // 父接口在依赖包里，看不到它继承了什么。
        interface("import lib.BaseMapperX;", "BaseMapperX<User>"),
    ] {
        let found = java_findings(&[(JAVA, &java), plus]);
        assert_eq!(found.len(), 1, "{java}\n{found:?}");
        assert!(found[0].contains("mine"), "{found:?}");

        let _host = host(&[(JAVA, &java), plus]);
        let doc = doc(JAVA, &java);
        let actions = |word: &str| -> Vec<String> {
            let at = caret(&java, word, word);
            let found = FeatureProvider.code_actions(&doc, Range::new(at, at));
            found.into_iter().filter_map(|a| a.data).collect()
        };
        assert!(
            actions("updateById").is_empty(),
            "{:?}",
            actions("updateById")
        );
        assert_eq!(actions("mine"), ["generate-xml:mine"]);
    }
    // 不是 MyBatis-Plus 的接口，同名方法照样要有 SQL。
    let plain = mapper(methods);
    assert_eq!(java_findings(&[(JAVA, &plain)]).len(), 2);
    // 公共父接口的语句在子接口的 XML 里，或由注入器提供。
    assert!(java_findings(&[plus]).is_empty());
}

#[test]
fn mapstruct_and_spring_data_interfaces_are_not_checked() {
    for java in [
        "package a;\nimport org.mapstruct.Mapper;\n@Mapper\npublic interface UserMapper {\n  UserVo toVo(User user);\n}",
        "package a.dao;\npublic interface UserDao extends JpaRepository<User, Long> {\n  User findByName(String name);\n}",
    ] {
        assert!(java_findings(&[(JAVA, java)]).is_empty(), "{java}");
    }
}

#[test]
fn only_parameters_that_cannot_exist_are_unknown() {
    let java = mapper(
        "  List<User> page(UserQuery q, RowBounds rows);\n  int two(@Param(\"ids\") List<Long> ids, @Param(Constants.WRAPPER) Wrapper<User> w);\n  int constant(@Param(Names.ID) Long id, @Param(\"b\") int b);",
    );
    let unknown = |body: &str| -> Vec<String> {
        let xml = mapper_xml(body);
        let mut found = xml_findings(&[(JAVA, &java), (XML, &xml)]);
        found.retain(|(code, _)| code == "param");
        found.into_iter().map(|(_, text)| text).collect()
    };
    for ordinary in [
        "<select id=\"page\">SELECT #{name}</select>",
        "<select id=\"two\">SELECT #{ids[0]} #{ids[0].x} #{ew.paramNameValuePairs.a}</select>",
        "<select id=\"two\">SELECT 1 <!-- #{old} ${sort} --></select>",
        "<select id=\"two\"><bind value=\"ids.size() > 0\" name=\"has\"/>SELECT #{has}</select>",
        "<select id=\"constant\">SELECT #{userId}</select>",
    ] {
        assert!(unknown(ordinary).is_empty(), "{ordinary}");
    }
    let wrong = "<select id=\"two\">SELECT #{idz[0]} #{old,jdbcType=INTEGER} <!-- x --></select>";
    assert_eq!(unknown(wrong), ["idz[0]", "old,jdbcType=INTEGER"]);
}

#[test]
fn a_write_without_where_is_reported_only_when_certain() {
    let java = mapper("  int x(@Param(\"ew\") Wrapper<User> ew, @Param(\"id\") Long id);");
    let reported = |body: &str| {
        let fragments = "<sql id=\"byId\">WHERE id = #{id}</sql><sql id=\"same\"><include refid=\"byId\"/></sql><sql id=\"cols\">a = 1</sql>";
        let xml = mapper_xml(&format!("{fragments}{body}"));
        let found = xml_findings(&[(JAVA, &java), (XML, &xml)]);
        found.iter().any(|(code, _)| code == "missing-where")
    };
    for body in [
        "<update id=\"x\">UPDATE t SET a = 1 ${ew.customSqlSegment}</update>",
        "<update id=\"x\">UPDATE t SET a = 1 <if test=\"ew != null\">${ew.customSqlSegment}</if></update>",
        "<delete id=\"x\">DELETE FROM t <include refid=\"same\"/></delete>",
        "<delete id=\"x\">DELETE FROM t <include refid=\"b.OtherMapper.byId\"/></delete>",
        "<delete id=\"x\">DELETE FROM t <where>id = 1</where></delete>",
        "<update id=\"x\">TRUNCATE TABLE t</update>",
        "<update id=\"x\" statementType=\"CALLABLE\">{call p()}</update>",
        "<update id=\"x\">CREATE TABLE t2 (a int)</update>",
    ] {
        assert!(!reported(body), "{body}");
    }
    for body in [
        "<delete id=\"x\">DELETE FROM t</delete>",
        "<delete id=\"x\"><!-- where --> DELETE FROM ${table}</delete>",
        "<update id=\"x\">UPDATE ${table} SET <include refid=\"cols\"/>, b = ${b}</update>",
        "<update id=\"x\"><![CDATA[ update t set a = 1 ]]></update>",
    ] {
        assert!(reported(body), "{body}");
    }
}

#[test]
fn segments_of_a_wrapper_are_not_pasted_text() {
    let java = mapper("  int x(@Param(\"ew\") Wrapper<User> ew, @Param(\"s\") String s);");
    let xml = mapper_xml(
        "<select id=\"x\">SELECT ${ew.sqlSelect}, '${@a.Type@USER.getValue()}' FROM t ${ew.getCustomSqlSegment()} ${ew.customSqlSegment} ${ew.getCustomSqlSegment} ORDER BY ${s}</select>",
    );
    let found = xml_findings(&[(JAVA, &java), (XML, &xml)]);
    assert_eq!(found, [("raw-interpolation".to_owned(), "${s}".to_owned())]);
}

#[test]
fn every_number_compared_with_an_empty_string_is_reported() {
    let java = mapper(
        "  List<User> list(UserQuery q);\n  int named(@Param(\"q\") UserQuery q, @Param(\"n\") int n);",
    );
    let query = "package a;\npublic class UserQuery {\n  private String name;\n  private Integer status;\n  private Long[] ids;\n}";
    let xml = mapper_xml(
        "<select id=\"list\">SELECT 1 <if test=\"name != null and name != '' and status!=''\">x</if><choose><when test='status != \"\"'>y</when></choose><if test=\"ids != ''\">z</if></select>\n<select id=\"named\">SELECT 1 <if test=\"q.status != '' and q.name != '' and n != ''\">x</if></select>",
    );
    let found = xml_findings(&[(JAVA, &java), ("/p/a/UserQuery.java", query), (XML, &xml)]);
    let marked: Vec<_> = found.iter().map(|(_, text)| text.as_str()).collect();
    assert!(found.iter().all(|(code, _)| code == "numeric-empty-string"));
    assert_eq!(
        marked,
        ["status!=''", "status != \"\"", "q.status != ''", "n != ''"]
    );
}

#[test]
fn a_finding_is_in_the_right_column_after_wide_characters() {
    let java = mapper("  int one();");
    let xml = mapper_xml("<!-- 😀中 --><select id=\"none\">SELECT 1</select>");
    let found = xml_findings(&[(JAVA, &java), (XML, &xml)]);
    assert_eq!(found[0].1, "none");
}

// ---------------------------------------------------------------- 跳转与补全

fn targets(path: &str, text: &str, at: Position) -> Vec<(String, u32)> {
    let mut found = FeatureProvider.definition(&doc(path, text), at);
    found
        .drain(..)
        .map(|l| (l.path, l.range.start.line))
        .collect()
}

#[test]
fn a_service_call_goes_to_the_imported_mapper() {
    let java = |package: &str| {
        format!("package {package};\npublic interface UserMapper {{ User one(Long id); }}")
    };
    let xml = |package: &str| {
        format!(
            "<mapper namespace=\"{package}.UserMapper\">\n<select id=\"one\">A</select></mapper>"
        )
    };
    let service = "package com.b.service;\nimport com.b.UserMapper;\nclass S {\n  UserMapper userMapper;\n  com.a.UserMapper old;\n  void f() { userMapper.one(1L); old.one(1L); }\n}";
    let _host = host(&[
        ("/p/m1/com/a/UserMapper.java", &java("com.a")),
        ("/p/m2/com/b/UserMapper.java", &java("com.b")),
        ("/p/m1/r/UserMapper.xml", &xml("com.a")),
        ("/p/m2/r/UserMapper.xml", &xml("com.b")),
    ]);
    let path = "/p/m2/com/b/service/S.java";
    let at = |mark: &str| targets(path, service, caret(service, mark, "one"));
    assert_eq!(at("userMapper.one"), [("/p/m2/r/UserMapper.xml".into(), 1)]);
    assert_eq!(at("old.one"), [("/p/m1/r/UserMapper.xml".into(), 1)]);
}

/// 两个包里都有 `User`；`b` 里的继承 `BaseEntity`，部门和角色是关联对象。
const CLASSES: &[(&str, &str)] = &[
    (
        "/p/a/other/User.java",
        "package a.other;\npublic class User { private String name; }",
    ),
    (
        "/p/b/User.java",
        "package b;\nimport b.dept.Dept;\npublic class User extends BaseEntity {\n  private String name;\n  @TableField(\"nick_nm\")\n  private String nick;\n  private Dept dept;\n  private List<Role> roles;\n}",
    ),
    (
        "/p/b/BaseEntity.java",
        "package b;\npublic class BaseEntity {\n  private Long id;\n}",
    ),
    (
        "/p/b/dept/Dept.java",
        "package b.dept;\npublic class Dept {\n  private String name;\n  private String leader;\n}",
    ),
    (
        "/p/b/Role.java",
        "package b;\npublic class Role {\n  private String name;\n  private String code;\n}",
    ),
    (
        "/p/a/UserMapper.java",
        "package a;\nimport b.User;\npublic interface UserMapper {\n  int save(@Param(\"user\") User u, @Param(\"n\") int n);\n  int only(@Param(\"user\") User u);\n  int plain(User u, RowBounds r);\n  int batch(@Param(\"list\") List<User> users);\n  int byId(Long id);\n}",
    ),
];

#[test]
fn result_map_attributes_go_to_the_object_they_describe() {
    let xml = mapper_xml(
        "<resultMap id=\"m\" type=\"b.User\"><id column=\"id\" property=\"id\"/><result column=\"nick_nm\"/><result column=\"other\" property=\"name\"/>\n<association property=\"dept\"><result column=\"dn\" property=\"name\"/></association>\n<collection property=\"roles\" ofType=\"b.Role\"><result column=\"rn\" property=\"name\"/></collection></resultMap>\n<resultMap id=\"alias\" type=\"user\"><result column=\"z\" property=\"name\"/></resultMap>",
    );
    let _host = host(CLASSES);
    let at = |mark: &str, word: &str| targets(XML, &xml, caret(&xml, mark, word));
    let user = |line| vec![("/p/b/User.java".to_owned(), line)];
    assert_eq!(
        at("property=\"id", "id"),
        [("/p/b/BaseEntity.java".into(), 2)]
    );
    assert_eq!(at("column=\"nick_nm", "nick_nm"), user(5));
    assert_eq!(at("column=\"other", "other"), user(3));
    assert_eq!(at("association", "dept"), user(6));
    assert_eq!(
        at("column=\"dn", "name"),
        [("/p/b/dept/Dept.java".into(), 2)]
    );
    assert_eq!(at("column=\"dn", "dn"), [("/p/b/dept/Dept.java".into(), 2)]);
    assert_eq!(at("column=\"rn", "name"), [("/p/b/Role.java".into(), 2)]);
    assert_eq!(
        at("column=\"z", "name"),
        user(3),
        "别名按接口的 import 区分"
    );
    // 补全也按那一层对象来。
    let labels = |mark: &str| -> Vec<String> {
        let at = caret(&xml, mark, "name");
        let items = FeatureProvider.completion(&doc(XML, &xml), at, None);
        items.into_iter().map(|i| i.label).collect()
    };
    assert_eq!(labels("column=\"dn"), ["name", "leader"]);
    assert_eq!(labels("column=\"rn"), ["name", "code"]);
}

#[test]
fn placeholders_go_to_the_parameter_or_its_property() {
    let _host = host(CLASSES);
    let go = |statement: &str, mark: &str, word: &str| {
        let xml = mapper_xml(statement);
        targets(XML, &xml, caret(&xml, mark, word))
    };
    let user = |line| vec![("/p/b/User.java".to_owned(), line)];
    let leader = vec![("/p/b/dept/Dept.java".to_owned(), 3)];
    let parameter = |line| vec![(JAVA.to_owned(), line)];
    for (id, expression, word, target) in [
        ("only", "user.name", "name", user(3)),
        ("only", "user", "user", parameter(4)),
        ("save", "user.nick", "nick", user(5)),
        ("save", "user.dept.leader", "leader", leader.clone()),
        ("save", "n", "n}", parameter(3)),
        ("plain", "name", "name", user(3)),
        (
            "plain",
            "id",
            "id}",
            vec![("/p/b/BaseEntity.java".to_owned(), 2)],
        ),
        ("batch", "list[0].name", "name", user(3)),
        ("only", "nobody.name", "nobody", vec![]),
    ] {
        let statement = format!("<insert id=\"{id}\">#{{{expression}}}</insert>");
        assert_eq!(go(&statement, "#{", word), target, "{id} {expression}");
    }
    let test =
        "<insert id=\"save\"><if test=\"n > 1 and user.dept.leader != null\">x</if></insert>";
    assert_eq!(go(test, "test=", "leader"), leader);
    assert_eq!(go(test, "test=", "dept"), user(6));
    let scalar = "<insert id=\"byId\"><if test=\"key != null\">x</if></insert>";
    assert_eq!(go(scalar, "test=", "key"), parameter(7));
    assert!(go(scalar, "test=", "null").is_empty());
}

#[test]
fn references_go_to_what_they_name() {
    let xml = mapper_xml(
        "<resultMap id=\"base\" type=\"b.User\"/>\n<sql id=\"cols\">id</sql>\n<resultMap id=\"m\" extends=\"base\" type=\"b.User\"><association property=\"dept\" select=\"a.DeptMapper.byId\"/><collection property=\"roles\" select=\"a.DeptMapper.annotated\"/></resultMap>\n<select id=\"one\" resultMap=\"base, a.DeptMapper.dept\">SELECT <include refid=\"cols\"/>, <include refid=\"a.DeptMapper.cols\"/>, <include refid=\"extra\"/>, <include refid=\"none\"/></select>",
    );
    let dept = "<mapper namespace=\"a.DeptMapper\">\n<resultMap id=\"dept\" type=\"X\"/>\n<sql id=\"cols\">x</sql>\n<select id=\"byId\">SELECT 1</select></mapper>";
    let _host = host(&[
        (XML, &xml),
        ("/p/r/dept.xml", dept),
        ("/p/r/more.xml", &mapper_xml("<sql id=\"extra\">e</sql>")),
        (
            "/p/a/DeptMapper.java",
            "package a;\npublic interface DeptMapper {\n  @Select(\"SELECT 1\")\n  Role annotated(Long id);\n}",
        ),
    ]);
    let at = |mark: &str, word: &str| targets(XML, &xml, caret(&xml, mark, word));
    let other = |line| vec![("/p/r/dept.xml".to_owned(), line)];
    let here = |line| vec![(XML.to_owned(), line)];
    assert_eq!(at("refid=\"cols", "cols"), here(2));
    assert_eq!(at("resultMap=\"", "base"), here(1));
    assert_eq!(at("extends", "base"), here(1));
    assert_eq!(at("resultMap=\"", "DeptMapper.dept"), other(1));
    assert_eq!(at("refid=\"a.", "cols"), other(2));
    assert_eq!(at("select=\"a", "byId"), other(3));
    assert_eq!(at("refid=\"extra", "extra"), [("/p/r/more.xml".into(), 1)]);
    let annotated = [("/p/a/DeptMapper.java".into(), 3)];
    assert_eq!(
        at("select=\"a.DeptMapper.annotated", "annotated"),
        annotated
    );
    assert!(at("refid=\"none", "none").is_empty());
}

#[test]
fn an_id_goes_back_to_where_it_is_used() {
    let xml = mapper_xml(
        "<sql id=\"cols\">id</sql>\n<sql id=\"idle\">x</sql>\n<resultMap id=\"base\" type=\"b.User\"/>\n<resultMap id=\"m\" extends=\"base\" type=\"b.User\"/>\n<select id=\"one\" resultMap=\"base\">SELECT <include refid=\"cols\"/></select>\n<select id=\"two\" resultMap=\"m\">SELECT <include refid=\"cols\"/></select>\n<select id=\"cols\" resultType=\"int\">SELECT 1</select>",
    );
    let _host = host(&[
        (XML, &xml),
        (JAVA, &mapper("  User one();\n  User two();\n  int cols();")),
        // 同一个 Mapper 的另一个文件、别的 Mapper，和一个同名但不相干的。
        (
            "/p/r/more.xml",
            &mapper_xml("<select id=\"three\">SELECT <include refid=\"cols\"/></select>"),
        ),
        (
            "/p/r/dept.xml",
            "<mapper namespace=\"a.DeptMapper\">\n<sql id=\"cols\">x</sql>\n<select id=\"dept\">SELECT <include refid=\"cols\"/>,\n<include refid=\"a.UserMapper.cols\"/></select></mapper>",
        ),
    ]);
    let at = |mark: &str, word: &str| {
        let mut found = targets(XML, &xml, caret(&xml, mark, word));
        found.sort();
        found
    };
    let here = |line| (XML.to_owned(), line);
    assert_eq!(
        at("<sql id=\"cols", "cols"),
        [
            here(5),
            here(6),
            ("/p/r/dept.xml".to_owned(), 2),
            ("/p/r/more.xml".to_owned(), 1),
        ]
    );
    assert_eq!(at("<resultMap id=\"base", "base"), [here(4), here(5)]);
    assert_eq!(at("<resultMap id=\"m", "m\""), [here(6)]);
    assert!(at("<sql id=\"idle", "idle").is_empty());
    // 语句的 id 仍然跳到方法。
    assert_eq!(at("<select id=\"cols", "cols"), [(JAVA.to_owned(), 4)]);
}

#[test]
fn a_nested_query_goes_back_to_its_caller() {
    let xml = mapper_xml(
        "<resultMap id=\"m\" type=\"b.User\"><collection property=\"roles\" select=\"rolesOf\"/></resultMap>\n<select id=\"rolesOf\">SELECT 1</select>",
    );
    let _host = host(&[(XML, &xml), (JAVA, &mapper(""))]);
    let at = caret(&xml, "<select id=\"rolesOf", "rolesOf");
    assert_eq!(targets(XML, &xml, at), [(XML.to_owned(), 1)]);
}

#[test]
fn an_inherited_statement_goes_to_the_parent_interface() {
    let own = "package a;\npublic interface UserMapper extends CommonMapper<User> {}";
    let common = "package a;\npublic interface CommonMapper<T> {\n  default int save() { return save(null); }\n  int save(T row);\n}";
    let xml = mapper_xml("<insert id=\"save\">INSERT 1</insert>");
    let _host = host(&[(JAVA, own), ("/p/a/CommonMapper.java", common), (XML, &xml)]);
    let found = targets(XML, &xml, caret(&xml, "id=\"save", "save"));
    assert_eq!(found, [("/p/a/CommonMapper.java".into(), 3)]);
}

/// 表名、列名和关键字由 OpenIDEA 提示；插件再加一份固定的关键字，会排到表名前面。
#[test]
fn sql_files_get_no_keywords_from_the_plugin() {
    let _host = host(&[]);
    let sql = Document {
        language: "sql".into(),
        ..doc("/p/a.sql", "select * from t")
    };
    let end = Position::new(0, 15);
    assert!(FeatureProvider.completion(&sql, end, None).is_empty());
}

/// 在 `|` 处提示的类，按编辑器显示的顺序：`filter_text` 就是已经写的，都算一样像，只看 `sort_text`。
fn shown_classes(xml: &str) -> Vec<String> {
    let at = xml.find('|').unwrap();
    let text = xml.replacen('|', "", 1);
    let position = crate::syntax::text::range(&text, at, at).start;
    let doc = doc("/p/shop/src/main/resources/UserMapper.xml", &text);
    let mut items = FeatureProvider.completion(&doc, position, None);
    let typed = text[..at].rsplit('"').next();
    assert!(items.iter().all(|i| i.filter_text.as_deref() == typed));
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    items.into_iter().map(|i| i.insert_text).collect()
}

#[test]
fn the_class_that_is_meant_comes_first() {
    let mut paths: Vec<String> = [
        "common/src/main/java/common/User",
        "common/src/main/java/common/UserMapper",
        "common/src/main/java/common/AuthUserContext",
        "shop/src/main/java/shop/User",
        "shop/src/main/java/shop/UserAddress",
        "shop/src/main/java/shop/UserMapper",
        "shop/src/main/java/shop/OrderMapper",
        "copy/src/main/java/shop/User",
    ]
    .iter()
    .map(|name| format!("/p/{name}.java"))
    .collect();
    // 名字里都有 `us`，按字母排在 `User` 前面，比一次提示的 200 个还多。
    paths.extend((0..250).map(|i| format!("/p/shop/src/main/java/shop/Status{i}.java")));
    let files: Vec<_> = paths.iter().map(|path| (path.as_str(), "")).collect();
    let _host = host(&files);
    let result_type = |typed: &str| {
        let select = format!("<select id=\"a\" resultType=\"{typed}|\"/>");
        shown_classes(&format!(
            "<mapper namespace=\"shop.UserMapper\">{select}</mapper>"
        ))
    };
    assert_eq!(
        result_type("User"),
        [
            "shop.User",
            "common.User",
            "shop.UserMapper",
            "common.UserMapper",
            "shop.UserAddress",
            "common.AuthUserContext",
        ]
    );
    // 什么都没写、只写了一点、小写、写了包名，都先给这个 Mapper 自己的实体。
    for typed in ["", "us", "user", "shop.Us"] {
        assert_eq!(result_type(typed)[0], "shop.User", "{typed}");
    }
    assert_eq!(result_type("us").len(), 200);
    // 写明了包名就听他的，不管哪个更近。
    assert_eq!(result_type("common.User")[0], "common.User");

    // namespace 是接口：先给像 Mapper 的，和文件同名的最前。
    let namespace =
        |typed: &str| shown_classes(&format!("<mapper namespace=\"{typed}|\"></mapper>"));
    let mappers = ["shop.UserMapper", "common.UserMapper", "shop.OrderMapper"];
    assert_eq!(namespace("")[..3], mappers);
    let user = [mappers[0], mappers[1], "shop.User"];
    assert_eq!(namespace("User")[..3], user);
    assert_eq!(namespace("Auth"), ["common.AuthUserContext"]);
}

#[test]
fn completion_after_a_select_key_belongs_to_the_insert() {
    let java = mapper(
        "  int save(@Param(\"user\") String user);\n  User one(@Param(\"other\") Long other);",
    );
    let xml = mapper_xml(
        "<insert id=\"save\">\n<selectKey keyProperty=\"id\" resultType=\"long\">SELECT 1</selectKey>\ninsert into t values (#{ })</insert>\n<select id=\"one\">SELECT 1</select>",
    );
    let _host = host(&[(JAVA, &java)]);
    let at = caret(&xml, "#{", "{");
    let items = FeatureProvider.completion(&doc(XML, &xml), at, None);
    let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["user"]);
}

#[test]
fn same_named_classes_are_told_apart_or_left_alone() {
    let class = |package: &str| format!("package {package};\npublic class Order {{}}");
    let (a, b, t) = (class("a"), class("b"), class("t"));
    let find = |files: &[(&str, &str)], name: &str, from: &str| {
        let _host = host(files);
        let project = openidea_plugin::host::project_of("/p/x").unwrap();
        let from = crate::syntax::java::parse_java(from);
        crate::project::java_files::find_java_from(&project, name, from.as_ref())
            .map(|(path, _)| path)
    };
    let both = [
        ("/p/a/Order.java", a.as_str()),
        ("/p/b/Order.java", b.as_str()),
    ];
    let b_path = Some("/p/b/Order.java".to_owned());
    for (name, from) in [
        ("Order", "package c;\nimport b.Order;\nclass X {}"),
        ("Order", "package b;\nclass X {}"),
        ("Order", "package c;\nimport b.*;\nclass X {}"),
        ("b.Order", "package a;\nclass X {}"),
    ] {
        assert_eq!(find(&both, name, from), b_path, "{from}");
    }
    assert_eq!(find(&both, "Order", "package c;\nclass X {}"), None);
    // 只有一个，或另一个在测试代码里、是另一个模块里的副本时，不会弄错。
    let one = [
        ("/p/b/Order.java", b.as_str()),
        ("/p/src/test/java/t/Order.java", t.as_str()),
        ("/p/copy/b/Order.java", b.as_str()),
    ];
    assert_eq!(find(&one, "Order", "package c;\nclass X {}"), b_path);
}

#[test]
fn build_output_is_skipped_but_a_project_in_a_build_folder_is_not() {
    let root = "/home/build/target/shop";
    for (path, output) in [
        ("src/main/resources/mapper/A.xml", false),
        ("src/main/resources/mapper/build/A.xml", false),
        ("target/classes/mapper/A.xml", true),
        ("order/build/resources/main/mapper/A.xml", true),
    ] {
        assert_eq!(
            is_build_output(root, &format!("{root}/{path}")),
            output,
            "{path}"
        );
    }
}

// ---------------------------------------------------------------- 改名

fn renamed(path: &str, text: &str, at: Position, name: &str) -> Vec<(String, Vec<TextEdit>)> {
    MybatisRename.rename(&doc(path, text), at, name).unwrap()
}

#[test]
fn a_renamed_statement_changes_everywhere_it_is_named() {
    let java = mapper("  default User one() { return one(1L); }\n  User one(Long id);");
    let xml = mapper_xml(
        "<resultMap id=\"one\" type=\"a.User\"><association property=\"boss\" select=\"one\"/><association property=\"x\" select=\"b.UserMapper.one\"/></resultMap>\n<select id=\"one\" databaseId=\"mysql\">SELECT 1</select>\n<select id=\"one\" databaseId=\"oracle\" resultMap=\"one\">SELECT 1</select>\n<select id=\"one1\">SELECT 1</select>",
    );
    let other = "<mapper namespace=\"a.DeptMapper\"><resultMap id=\"d\" type=\"X\"><association property=\"u\" select=\"a.UserMapper.one\"/><association property=\"v\" select=\"one\"/></resultMap><select id=\"one\">SELECT 1</select></mapper>";
    let files = [
        (JAVA, java.as_str()),
        (XML, xml.as_str()),
        ("/p/r/DeptMapper.xml", other),
        ("/p/target/classes/UserMapper.xml", xml.as_str()),
    ];
    let _host = host(&files);
    let expected_xml = xml
        .replace("select=\"one\"", "select=\"get\"")
        .replace("<select id=\"one\"", "<select id=\"get\"");
    let expected_other = other.replace("a.UserMapper.one", "a.UserMapper.get");
    let check = |edits: &[(String, Vec<TextEdit>)]| {
        for (path, edits) in edits {
            let (_, text) = files.iter().find(|(p, _)| p == path).unwrap();
            let expected = match path.as_str() {
                XML => expected_xml.clone(),
                JAVA => java.replace("User one(Long id)", "User get(Long id)"),
                _ => expected_other.clone(),
            };
            assert_eq!(apply(text, edits), expected, "{path}");
        }
    };
    let from_java = renamed(JAVA, &java, caret(&java, "one(Long", "one"), "get");
    assert_eq!(from_java.len(), 2, "Java 由语言服务器改");
    check(&from_java);
    for mark in ["select id=\"one", "select=\"one"] {
        let from_xml = renamed(XML, &xml, caret(&xml, mark, "one"), "get");
        assert_eq!(from_xml.len(), 3);
        check(&from_xml);
    }
}

#[test]
fn renaming_a_default_overload_leaves_the_statement_alone() {
    let java = mapper("  default User one() { return one(1L); }\n  User one(Long id);");
    let xml = mapper_xml("<select id=\"one\">SELECT 1</select>");
    let _host = host(&[(JAVA, &java), (XML, &xml)]);
    assert!(renamed(JAVA, &java, caret(&java, "one()", "one"), "get").is_empty());
}

#[test]
fn renaming_from_the_xml_says_which_calls_stay() {
    let java = mapper("  User one(Long id);");
    let xml = mapper_xml("<select id=\"one\">SELECT 1</select>");
    let service = "package a;\nclass S { UserMapper m; void f() { m.one(1L); } }";
    let unrelated = "package a;\nclass T { void f() { x.one(1L); } }";
    let mock = host(&[(JAVA, &java), (XML, &xml), ("/p/a/T.java", unrelated)]);
    renamed(XML, &xml, caret(&xml, "id=\"one", "one"), "get");
    assert!(mock.notifications().is_empty());
    let mock = host(&[
        (JAVA, &java),
        (XML, &xml),
        ("/p/a/T.java", unrelated),
        ("/p/a/S.java", service),
    ]);
    renamed(XML, &xml, caret(&xml, "id=\"one", "one"), "get");
    let said = mock.notifications();
    assert_eq!(said.len(), 1);
}

#[test]
fn renaming_the_interface_changes_its_namespace() {
    let java = mapper("  User one(Long id);");
    let xml = mapper_xml("<select id=\"one\">SELECT 1</select>");
    let other = "<mapper namespace=\"a.UserMapperExt\"><cache-ref namespace='a.UserMapper'/>\n<resultMap id=\"d\" type=\"a.UserMapper$Row\"><association property=\"u\" select=\"a.UserMapper.one\"/><association property=\"v\" select=\"x.a.UserMapper.one\"/></resultMap></mapper>";
    let beans = "<beans><bean class=\"a.UserMapper\"/></beans>";
    let service = "package b;\nimport a.UserMapper;\nclass S { UserMapper userMapper; }";
    let _host = host(&[
        (JAVA, &java),
        (XML, &xml),
        ("/p/r/UserMapperExt.xml", other),
        ("/p/r/beans.xml", beans),
        ("/p/b/S.java", service),
    ]);
    let from_interface = renamed(
        JAVA,
        &java,
        caret(&java, "interface", "User"),
        "MemberMapper",
    );
    assert_eq!(from_interface.len(), 2);
    assert_eq!(
        apply(&xml, &from_interface[0].1),
        xml.replace("a.UserMapper", "a.MemberMapper")
    );
    let expected = other
        .replace("'a.UserMapper'", "'a.MemberMapper'")
        .replace("\"a.UserMapper$", "\"a.MemberMapper$")
        .replace("\"a.UserMapper.", "\"a.MemberMapper.");
    assert_eq!(apply(other, &from_interface[1].1), expected);
    // 在用到它的地方改名也一样；变量名不是接口。
    let at = |mark: &str| {
        renamed(
            "/p/b/S.java",
            service,
            caret(service, mark, "serMapper"),
            "M",
        )
    };
    assert_eq!(at("class S { UserMapper").len(), 2);
    assert!(at("userMapper;").is_empty());
}

#[test]
fn only_names_the_plugin_can_change_alone_offer_a_rename() {
    let java = mapper("  User one(Long id);");
    let xml = mapper_xml("<select id=\"one\">SELECT #{id}</select>");
    let _host = host(&[(JAVA, &java), (XML, &xml)]);
    let offers = |path: &str, text: &str, mark: &str| {
        MybatisRename
            .prepare_rename(&doc(path, text), caret(text, mark, mark))
            .is_some()
    };
    assert!(offers(XML, &xml, "one"));
    assert!(!offers(XML, &xml, "id}"));
    // 没有语言服务器时 Java 改不了，不能只改 XML。
    assert!(!offers(JAVA, &java, "one"));
}

/// 宿主改名和跳转时用索引里的关联：引用只含 id，不能把 namespace 一起换掉。
#[test]
fn indexed_references_cover_the_id_only() {
    let _host = host(&[]);
    let text = mapper_xml(
        "<resultMap id=\"m\" extends=\"b.N.base\" type=\"X\"/><select id=\"s\" resultMap=\"m\"><include refid=\"cols\"/></select><sql id=\"cols\"/>",
    );
    let edges =
        crate::features::index::MybatisIndexer.index(&openidea_plugin::indexing::Document {
            path: XML.into(),
            text: text.clone(),
            symbols: vec![],
        });
    let offset = |at| openidea_plugin::text::offset(&text, at).unwrap();
    let mut found: Vec<_> = edges
        .references
        .iter()
        .map(|a| {
            let marked = &text[offset(a.range.start)..offset(a.range.end)];
            (a.key.as_str(), marked)
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("a.UserMapper#map:m", "m"),
            ("a.UserMapper#sql:cols", "cols"),
            ("b.N#map:base", "base"),
            ("mb-java#a.UserMapper:s", "s"),
            ("use:/p/r/UserMapper.xml#map:m", "m"),
            ("use:/p/r/UserMapper.xml#sql:cols", "cols"),
            ("use:a.UserMapper#map:m", "m"),
            ("use:a.UserMapper#sql:cols", "cols"),
        ]
    );
    let defined = |key: &str| edges.definitions.iter().any(|d| d.key == key);
    assert!(defined("a.UserMapper#map:m") && defined("a.UserMapper#sql:cols"));
}

fn indexed(path: &str, text: &str) -> openidea_plugin::indexing::Edges {
    crate::features::index::MybatisIndexer.index(&openidea_plugin::indexing::Document {
        path: path.into(),
        text: text.into(),
        symbols: vec![],
    })
}

/// 光标是否在区间里；空区间只是一个位置，宿主跳得过去，但不当成能改的名字。
fn covers(range: Range, at: Position) -> bool {
    let key = |p: Position| (p.line, p.character);
    key(range.start) <= key(at) && key(at) < key(range.end)
}

/// 在 XML 里改 namespace 改不到 Java 文件，只改一边会让 Mapper 找不到自己的 SQL。
#[test]
fn the_namespace_is_not_offered_for_renaming() {
    let _host = host(&[]);
    let xml = mapper_xml("<select id=\"one\">SELECT 1</select>");
    let edges = indexed(XML, &xml);
    for word in ["a.UserMapper", "UserMapper", "Mapper\""] {
        let at = caret(&xml, "namespace=", word);
        let mut names = edges.definitions.iter().chain(&edges.references);
        assert!(names.all(|name| !covers(name.range, at)), "{word}");
    }
    // 接口上的图标仍然跳到这里。
    let start = xml.find("a.UserMapper").unwrap();
    let mut targets = edges.definitions.iter();
    let target = targets.find(|d| d.key == "mb-xml#a.UserMapper").unwrap();
    assert_eq!(target.range, crate::syntax::text::range(&xml, start, start));
}

/// 宿主的索引（`navigation.rs`）：只看各文件登记的关联，不调用插件，也就没有搜索。
struct HostIndex(Vec<(String, String, openidea_plugin::indexing::Edges)>);

impl HostIndex {
    fn of(files: &[(&str, &str)]) -> Self {
        let edges = |&(path, text): &(&str, &str)| (path.into(), text.into(), indexed(path, text));
        Self(files.iter().map(edges).collect())
    }

    /// 键相同的定义；同一模块里有的话，不给别的模块的。
    fn targets(&self, from: &str, key: &str) -> Vec<(&str, Range)> {
        let module = |path: &str| path.split("/src/").next().map(str::to_owned);
        let mut found = Vec::new();
        for (path, _, edges) in &self.0 {
            let same = edges.definitions.iter().filter(|d| d.key == key);
            found.extend(same.map(|d| (path.as_str(), d.range)));
        }
        if found.iter().any(|(path, _)| module(path) == module(from)) {
            found.retain(|(path, _)| module(path) == module(from));
        }
        found
    }

    /// 在光标处跳转到的文件和那里的单词，选择列表显示的就是这个单词。
    fn jump(&self, from: &str, mark: &str, word: &str) -> Vec<(&str, &str)> {
        let (_, text, edges) = self.0.iter().find(|(path, ..)| path == from).unwrap();
        let at = caret(text, mark, word);
        let references = edges.references.iter().filter(|r| covers(r.range, at));
        let mut out: Vec<_> = references
            .flat_map(|r| self.targets(from, &r.key))
            .map(|(path, range)| {
                let (_, text, _) = self.0.iter().find(|(p, ..)| p == path).unwrap();
                let at = crate::syntax::text::byte_at(text, range.start).unwrap();
                let (start, end) = crate::syntax::text::word_span(text, at).unwrap();
                (path, &text[start..end])
            })
            .collect();
        out.sort();
        out
    }

    /// 在光标处改名时改掉的地方：光标处全部的键指向的定义，和指向其中任何一个的引用。空区间不改。
    fn renames(&self, from: &str, mark: &str, word: &str) -> Vec<(&str, u32, &str)> {
        let (_, text, edges) = self.0.iter().find(|(path, ..)| path == from).unwrap();
        let at = caret(text, mark, word);
        let names = edges.definitions.iter().chain(&edges.references);
        let targets: Vec<_> = names
            .filter(|name| covers(name.range, at))
            .flat_map(|name| self.targets(from, &name.key))
            .collect();
        let mut out = std::collections::BTreeSet::new();
        for (path, text, edges) in &self.0 {
            let defined = edges.definitions.iter().map(|d| d.range);
            let defined = defined.filter(|&range| targets.contains(&(path, range)));
            let named = edges.references.iter().filter(|r| {
                let mut found = self.targets(path, &r.key).into_iter();
                found.any(|target| targets.contains(&target))
            });
            for range in defined.chain(named.map(|r| r.range)) {
                let at = |position| crate::syntax::text::byte_at(text, position).unwrap();
                if range.start != range.end {
                    let word = &text[at(range.start)..at(range.end)];
                    out.insert((path.as_str(), range.start.line, word));
                }
            }
        }
        out.into_iter().collect()
    }
}

const COMMON_XML: &str = "/p/common/src/CommonMapper.xml";
const SHOP_XML: &str = "/p/shop/src/OrderMapper.xml";
const MORE_XML: &str = "/p/shop/src/CommonMapper.xml";
const COPY_XML: &str = "/p/copy/src/CommonMapper.xml";

/// `CommonMapper` 的片段给自己、给别的模块的 Mapper、给它自己的另一个文件用；`copy` 模块里还有一份拷贝。
const FRAGMENTS: [(&str, &str); 4] = [
    (
        COMMON_XML,
        "<mapper namespace=\"a.CommonMapper\">\n<sql id=\"cols\">id</sql>\n<sql id=\"page\">limit 1</sql>\n<sql id=\"idle\">x</sql>\n<resultMap id=\"base\" type=\"X\"/>\n<resultMap id=\"full\" extends=\"base\" type=\"X\"><association property=\"o\" resultMap=\"base\"/></resultMap>\n<select id=\"list\" resultMap=\"base\">SELECT <include refid=\"cols\"/>, <include refid=\"cols\"/> <include refid=\"page\"/></select>\n<select id=\"a\" resultMap=\"full\">SELECT <include refid=\"cols\"/> <include refid=\"page\"/></select></mapper>",
    ),
    (
        SHOP_XML,
        "<mapper namespace=\"a.OrderMapper\">\n<sql id=\"cols\">x</sql>\n<select id=\"orders\" resultMap=\"a.CommonMapper.base\">SELECT <include refid=\"cols\"/> <include refid=\"a.CommonMapper.cols\"/></select></mapper>",
    ),
    (
        MORE_XML,
        "<mapper namespace=\"a.CommonMapper\">\n<select id=\"more\">SELECT <include refid=\"cols\"/></select></mapper>",
    ),
    (
        COPY_XML,
        "<mapper namespace=\"a.CommonMapper\">\n<sql id=\"cols\">id</sql>\n<select id=\"copied\">SELECT <include refid=\"cols\"/></select></mapper>",
    ),
];

/// 大项目里搜索会超过宿主的 50 毫秒，第一次点没有反应，所以由索引记着谁用了它。
#[test]
fn the_index_leads_from_an_id_to_the_statements_using_it() {
    let _host = host(&FRAGMENTS);
    let index = HostIndex::of(&FRAGMENTS);
    // 显示用到它的语句，一条语句用两次只算一处。
    assert_eq!(
        index.jump(COMMON_XML, "<resultMap id=\"base", "base"),
        [
            (COMMON_XML, "full"),
            (COMMON_XML, "list"),
            (SHOP_XML, "orders")
        ]
    );
    assert_eq!(
        index.jump(COMMON_XML, "<resultMap id=\"full", "full"),
        [(COMMON_XML, "a")]
    );
    assert!(index.jump(COMMON_XML, "<sql id=\"idle", "idle").is_empty());
    // 语句 `a` 的 id 只有一个字符，放不下它用到的第二个，就指着引用本身。拷贝用的是它自己那份。
    assert_eq!(
        index.jump(COMMON_XML, "<sql id=\"cols", "cols"),
        [
            (COMMON_XML, "cols"),
            (COMMON_XML, "list"),
            (MORE_XML, "more"),
            (SHOP_XML, "orders"),
        ]
    );
    // 同名的片段各是各的。
    assert_eq!(
        index.jump(SHOP_XML, "<sql id=\"cols", "cols"),
        [(SHOP_XML, "orders")]
    );
    // 引用那边照旧跳到定义。
    assert_eq!(
        index.jump(COMMON_XML, "refid=\"page", "page"),
        [(COMMON_XML, "page")]
    );
}

/// 片段在别的文件里用到时，宿主按索引改名会连带改到拷贝里的 `<sql id>`，但改不到拷贝里的引用；插件要把它补全。
#[test]
fn a_renamed_fragment_changes_in_every_copy() {
    let _host = host(&FRAGMENTS);
    let (path, text) = FRAGMENTS[0];
    let edits = renamed(path, text, caret(text, "<sql id=\"cols", "cols"), "columns");
    for (path, text) in FRAGMENTS {
        // `OrderMapper` 自己也有一个 `cols`，那是另一个片段。
        let expected = if path == SHOP_XML {
            text.replace("CommonMapper.cols", "CommonMapper.columns")
        } else {
            text.replace("\"cols\"", "\"columns\"")
        };
        let (_, edits) = edits.iter().find(|(p, _)| p == path).unwrap();
        assert_eq!(apply(text, edits), expected);
    }
    // 在引用上、在 resultMap 上改名也一样。
    let at = caret(text, "refid=\"cols", "cols");
    assert_eq!(renamed(path, text, at, "columns").len(), 4);
    let at = caret(text, "<resultMap id=\"base", "base");
    let paths: Vec<_> = renamed(path, text, at, "row")
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(paths, [COMMON_XML, SHOP_XML]);
}

/// 往回跳的位置在语句的 id 里，但语句和它用到的片段、resultMap 仍然各改各的名：
/// 宿主把指向同一个位置的当成同一个名字，会一起改掉。
#[test]
fn a_statement_and_what_it_uses_are_renamed_apart() {
    let java = "package a;\npublic interface CommonMapper {\n  X list();\n  X a();\n}";
    let java_path = "/p/common/src/CommonMapper.java";
    let mut files = vec![(java_path, java)];
    files.extend(FRAGMENTS.iter().filter(|(path, _)| *path != COPY_XML));
    let _host = host(&files);
    let index = HostIndex::of(&files);
    let renames = |mark: &str, word: &str| index.renames(COMMON_XML, mark, word);
    // `list` 用到了 `base`、`cols` 和 `page`。
    let list = [(java_path, 2, "list"), (COMMON_XML, 6, "list")];
    assert_eq!(renames("<select id=\"list", "list"), list);
    let from_java = index.renames(java_path, "X list", "list");
    assert_eq!(from_java, list);
    let a = [(java_path, 3, "a"), (COMMON_XML, 7, "a")];
    assert_eq!(renames("<select id=\"a", "\"a"), a);
    // 在标签上改和在引用上改一样。
    let page = [2, 6, 7].map(|line| (COMMON_XML, line, "page"));
    assert_eq!(renames("<sql id=\"page", "page"), page);
    assert_eq!(renames("refid=\"page", "page"), page);
    let cols = [
        (COMMON_XML, 1, "cols"),
        (COMMON_XML, 6, "cols"),
        (COMMON_XML, 7, "cols"),
        (MORE_XML, 1, "cols"),
        (SHOP_XML, 2, "cols"),
    ];
    assert_eq!(renames("<sql id=\"cols", "cols"), cols);
    assert_eq!(renames("refid=\"cols", "cols"), cols);
    let base = [
        (COMMON_XML, 4, "base"),
        (COMMON_XML, 5, "base"),
        (COMMON_XML, 6, "base"),
        (SHOP_XML, 2, "base"),
    ];
    assert_eq!(renames("<resultMap id=\"base", "base"), base);
    assert_eq!(renames("extends=\"base", "base"), base);
}

// ---------------------------------------------------------------- 搜索与速度

#[test]
fn search_finds_every_mapper() {
    let filler = "  // select select select\n".repeat(400);
    let java = |name: &str, method: &str| {
        format!("package a.dao;\npublic interface {name} {{\n{filler}  int {method}();\n}}")
    };
    let texts = [
        ("/p/a/AMapper.java", java("AMapper", "selectA")),
        ("/p/a/BDao.java", java("BDao", "selectB")),
        ("/p/a/dao/Orders.java", java("Orders", "selectC")),
        ("/p/a/Service.java", java("Service", "selectD")),
        (
            "/p/r/orders.xml",
            "<mapper namespace=\"a.dao.Orders\">\n<select id=\"selectE\">SELECT 1</select></mapper>".to_owned(),
        ),
        ("/p/r/beans.xml", "<bean id=\"selectF\"/>".to_owned()),
    ];
    let files: Vec<_> = texts
        .iter()
        .map(|(path, text)| (*path, text.as_str()))
        .collect();
    let mock = host(&files);
    let titles = |query: &str, limit: u32| {
        let page = crate::features::search::MybatisSearch
            .search("mybatis", query, limit, &mock.invocation())
            .unwrap();
        let titles: Vec<_> = page.items.into_iter().map(|i| i.title).collect();
        (titles.join(" "), page.has_more)
    };
    assert_eq!(
        titles("Select", 20),
        ("selectA selectB selectC selectE".into(), false)
    );
    assert_eq!(titles("selectB", 20), ("selectB".into(), false));
    assert_eq!(titles("select", 2), ("selectA selectB".into(), true));
    assert_eq!(titles(" ", 20), (String::new(), false));
}

#[test]
fn a_mapper_with_its_xml_next_to_it_needs_no_project_search() {
    let java = mapper("  int one();\n  int two();");
    let xml = mapper_xml("<select id=\"one\">SELECT 1</select>");
    let searches = |xml: &str| {
        let mock = host(&[(JAVA, &java), (XML, xml)]);
        let count = std::rc::Rc::new(Cell::new(0));
        let counter = count.clone();
        mock.on_search(move |_, _| {
            counter.set(counter.get() + 1);
            Ok(TextSearch::default())
        });
        let at = caret(&java, "two", "two");
        for _ in 0..10 {
            java_diagnostics(&doc(JAVA, &java));
            FeatureProvider.code_actions(&doc(JAVA, &java), Range::new(at, at));
        }
        count.get()
    };
    assert_eq!(searches(&xml), 1, "缺语句时搜一次，文件没变就不再搜");
    let complete = xml.replace("</mapper>", "<select id=\"two\">SELECT 1</select></mapper>");
    assert_eq!(searches(&complete), 0);
}

/// 宿主每个文件只收 4096 条关联，超过时整个文件的图标和跳转都没有。
#[test]
fn a_big_mapper_stays_within_the_index_limit() {
    let _host = host(&[]);
    for statements in [500, 1200] {
        let mut body = String::from("<sql id=\"c\">x</sql>\n");
        for i in 0..statements {
            let columns = "#{a}, ".repeat(40);
            body.push_str(&format!("<insert id=\"s{i}\">insert into t values ({columns}1) <include refid=\"c\"/></insert>\n"));
        }
        let edges = indexed(XML, &mapper_xml(&body));
        assert!(edges.definitions.len() + edges.references.len() <= 4096);
        assert_eq!(edges.markers.len(), statements + 1);
        // 放不下时整个不记，由插件现找，不给一份不全的。
        let back = edges.references.iter().any(|r| r.key.starts_with("use:"));
        assert_eq!(back, statements == 500);
    }
}

/// 大文件上各项功能的耗时：`cargo test --release timings -- --ignored --nocapture`。
#[test]
#[ignore = "prints timings"]
fn timings_on_large_mappers() {
    for statements in [30, 100, 300] {
        let mut xml = String::from("<mapper namespace=\"a.M\">\n");
        let mut java = String::from("package a;\npublic interface M {\n");
        for i in 0..statements {
            java.push_str(&format!("  /** 说明 */\n  List<User> s{i}(@Param(\"q\") UserQuery q, @Param(\"r\") Long r);\n"));
            xml.push_str(&format!("<!-- 语句 {i} -->\n<select id=\"s{i}\" resultType=\"a.User\">\n  select * from t\n  <where>\n"));
            for c in 0..12 {
                xml.push_str(&format!("    <if test=\"c{c} != null and c{c} != ''\">\n      and column_{c} = #{{q.c{c}}}\n    </if>\n"));
            }
            xml.push_str("  </where>\n</select>\n");
        }
        xml.push_str("</mapper>");
        java.push_str("}\n");
        let mock = MockHost::install();
        mock.set_project_root(Some("/p"));
        mock.add_file("/p/a/M.java", &java);
        mock.add_file("/p/r/M.xml", &xml);
        println!("{statements} statements, XML {} KB", xml.len() / 1024);
        let doc = |path: &str, language: &str, text: &str| Document {
            path: path.into(),
            language: language.into(),
            version: 1,
            text: text.into(),
        };
        let (x, j) = (
            doc("/p/r/M.xml", "xml", &xml),
            doc("/p/a/M.java", "java", &java),
        );
        let lang = openidea_plugin::language_features::Document {
            path: x.path.clone(),
            language: "xml".into(),
            version: 1,
            text: xml.clone(),
        };
        let index = openidea_plugin::indexing::Document {
            path: x.path.clone(),
            text: xml.clone(),
            symbols: vec![],
        };
        let time = |what: &str, call: &dyn Fn()| {
            let started = std::time::Instant::now();
            call();
            println!("  {what}: {:.1?}", started.elapsed());
        };
        time("index", &|| {
            crate::features::index::MybatisIndexer.index(&index);
        });
        time("symbols", &|| {
            crate::features::language::MybatisLanguage.document_symbols(&lang);
        });
        time("gutter", &|| {
            crate::features::actions::xml_gutter_actions(&lang);
        });
        time("XML diagnostics", &|| {
            crate::features::inspections::xml_diagnostics(&x);
        });
        time("Java diagnostics", &|| {
            crate::features::inspections::java_diagnostics(&j);
        });
        time("format", &|| {
            crate::features::language::format_mapper(&xml);
        });
    }
}
