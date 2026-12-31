use std::path::Path;

use crate::codegen::method_name::grammar::suggestions;
use crate::codegen::method_name::insert::bare_name;
use crate::codegen::method_name::insert::completion;
use crate::codegen::method_name::insert::edits;
use crate::codegen::method_name::mapping::Column;
use crate::codegen::method_name::mapping::Mapping;
use crate::codegen::method_name::mapping::entity_mapping;
use crate::codegen::method_name::mapping::mapping_for;
use crate::codegen::method_name::sql::annotation_sql;
use crate::codegen::method_name::sql::generate;
use crate::syntax::java::parse_java;
use crate::syntax::xml::attribute;
use crate::syntax::xml::parse_mapper;
use openidea_plugin::Project;
use openidea_plugin::TextEdit;
use openidea_plugin::host;
use openidea_plugin::mock::MockHost;
use openidea_plugin::text;

fn blog() -> Mapping {
    let column = |property: &str, column: &str, ty: &str| Column {
        property: property.into(),
        column: column.into(),
        ty: ty.into(),
        ..Column::default()
    };
    Mapping {
        entity: "Blog".into(),
        entity_fqn: "template.Blog".into(),
        table: "t_blog".into(),
        columns: vec![
            column("id", "id", "Long"),
            column("title", "title", "String"),
            column("content", "content", "String"),
            column("money", "money", "BigDecimal"),
            column("age", "age", "Integer"),
            column("createTime", "create_time", "Date"),
        ],
        result_map: Some("BaseResultMap".into()),
        column_list: Some("Base_Column_List".into()),
        entity_imports: vec!["java.math.BigDecimal".into(), "java.util.Date".into()],
        ..Mapping::default()
    }
}

/// 只比较 SQL 本身：样例的换行、大小写与 jdbcType 写法彼此不统一。
fn normalize(xml: &str) -> String {
    let mut out: String = xml
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    while let Some(at) = out.find(",jdbctype=") {
        let end = out[at..].find('}').map_or(out.len(), |i| at + i);
        out.replace_range(at..end, "");
    }
    out
}

/// MybatisX 自带的「方法名 → 声明 + XML」样例，逐个对照。
#[test]
fn matches_the_mybatisx_samples() {
    // 这几个样例把前缀与后缀匹配写反了，见 `condition` 里的说明。
    let reversed = ["StartWith", "EndWith"];
    let mapping = blog();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mybatisx");
    let (mut checked, mut failures) = (0, Vec::new());
    for dir in ["select", "insert", "update", "delete"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "xml") {
                continue;
            }
            let xml = std::fs::read_to_string(&path).unwrap();
            let start = xml.rfind(&format!("<{dir} ")).unwrap();
            let end = xml.rfind(&format!("</{dir}>")).unwrap() + dir.len() + 3;
            let expected = &xml[start..end];
            let id = attribute(&expected[1..expected.find('>').unwrap()], "id").unwrap();
            if reversed.iter().any(|r| id.ends_with(r)) {
                continue;
            }
            checked += 1;
            let Some(actual) = generate(id, &mapping) else {
                failures.push(format!("{id}: not generated"));
                continue;
            };
            if normalize(&actual.xml) != normalize(expected) {
                failures.push(format!("{id}:\n{}\nexpected\n{expected}", actual.xml));
            }
            let java = std::fs::read_to_string(path.with_extension("java")).unwrap();
            let declaration = format!("{} {id}({});", actual.returns, actual.params);
            if !normalize(&java).contains(&normalize(&declaration)) {
                failures.push(format!("{id}: {declaration}\nexpected in\n{java}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n----\n"));
    assert!(checked >= 35, "only {checked} samples");
}

#[test]
fn prefix_and_suffix_matches_follow_their_names() {
    let xml = |name| generate(name, &blog()).unwrap().xml;
    assert!(xml("selectByTitleStartWith").contains("CONCAT(#{title,jdbcType=VARCHAR}, '%')"));
    assert!(xml("selectByTitleEndWith").contains("CONCAT('%', #{title,jdbcType=VARCHAR})"));
}

#[test]
fn picks_fields_one_row_counts_and_sorts() {
    let g = generate("selectOneById", &blog()).unwrap();
    assert_eq!(g.returns, "Blog");
    let g = generate(
        "findTitleAndAgeByIdOrTitleIsNullOrderByAgeDescAndId",
        &blog(),
    )
    .unwrap();
    assert!(g.xml.contains("title, age\n"));
    assert!(g.xml.contains("OR title is null"));
    assert!(g.xml.contains("order by age desc, id"));
    let g = generate("countByAgeNot", &blog()).unwrap();
    assert_eq!(g.returns, "int");
    assert!(g.xml.contains("resultType=\"int\""));
}

#[test]
fn refuses_names_it_cannot_honour() {
    for name in [
        "selectByNope",
        "select",
        "deleteBy",
        "delete",
        // 没有条件的整表更新不生成。
        "updateAge",
        "updateSelectiveById",
        "insertFoo",
        "selectByIdOrderBy",
    ] {
        assert_eq!(generate(name, &blog()), None, "{name}");
    }
}

#[test]
fn a_longer_field_name_wins_and_falls_back() {
    let mut mapping = blog();
    mapping.columns.push(Column {
        property: "idIn".into(),
        column: "id_in".into(),
        ty: "Long".into(),
        ..Column::default()
    });
    assert!(
        generate("selectByIdIn", &mapping)
            .unwrap()
            .xml
            .contains("id_in = ")
    );
    assert!(
        generate("selectByIdInIn", &mapping)
            .unwrap()
            .xml
            .contains("id_in in")
    );
}

#[test]
fn suggestions_continue_the_typed_name() {
    let names = |typed: &str| suggestions(typed, &blog().columns);
    assert!(names("sel").contains(&"select".to_owned()));
    assert!(names("select").contains(&"selectBy".to_owned()));
    assert!(names("selectByT").contains(&"selectByTitle".to_owned()));
    assert!(names("selectByt").contains(&"selectByTitle".to_owned()));
    let after = names("selectByTitle");
    for wanted in [
        "selectByTitleLike",
        "selectByTitleAnd",
        "selectByTitleOrderBy",
    ] {
        assert!(after.contains(&wanted.to_owned()), "{wanted}");
    }
    assert!(!names("deleteById").contains(&"deleteByIdOrderBy".to_owned()));
    assert!(names("selectByNope").is_empty());
}

const ENTITY: &str = "package com.example.entity;\n\nimport com.baomidou.mybatisplus.annotation.TableField;\nimport java.math.BigDecimal;\n\n@TableName(\"t_order\")\npublic class Order extends BaseEntity {\n    private static final long serialVersionUID = 1L;\n    @TableField(\"order_no\")\n    private String no;\n    @TableField(fill = FieldFill.INSERT)\n    private BigDecimal amount;\n    @TableField(exist = false)\n    private String extra;\n}\n";
const BASE: &str =
    "package com.example.entity;\n\npublic class BaseEntity {\n    private Long id;\n}\n";
const MAPPER: &str = "package com.example.mapper;\n\nimport com.baomidou.mybatisplus.core.mapper.BaseMapper;\nimport com.example.entity.Order;\n\npublic interface OrderMapper extends BaseMapper<Order> {\n    // selectByAmount\n    selectByAmountGreaterThan\n\n    int existing();\n}\n";
const XML: &str =
    "<?xml version=\"1.0\"?>\n<mapper namespace=\"com.example.mapper.OrderMapper\">\n\n</mapper>\n";

fn project() -> MockHost {
    let host = MockHost::install();
    host.set_project_root(Some("/p"));
    host.add_file("/p/src/main/java/com/example/entity/Order.java", ENTITY);
    host.add_file("/p/src/main/java/com/example/entity/BaseEntity.java", BASE);
    host.add_file(
        "/p/src/main/java/com/example/mapper/OrderMapper.java",
        MAPPER,
    );
    host.add_file("/p/src/main/resources/mapper/OrderMapper.xml", XML);
    host
}

fn apply(text: &str, edits: &[TextEdit]) -> String {
    let mut edits: Vec<_> = edits
        .iter()
        .map(|e| {
            (
                text::offset(text, e.range.start).unwrap(),
                text::offset(text, e.range.end).unwrap(),
                &e.text,
            )
        })
        .collect();
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = text.to_owned();
    for (start, end, new) in edits {
        out.replace_range(start..end, new);
    }
    out
}

#[test]
fn a_bare_name_becomes_a_declaration_imports_and_a_statement() {
    let host = project();
    let path = "/p/src/main/java/com/example/mapper/OrderMapper.java";
    let project = host::project_of(path).unwrap();
    let edits = edits(&project, path, MAPPER, "selectByAmountGreaterThan").unwrap();
    assert_eq!(edits.len(), 2);
    let java = apply(MAPPER, &edits[0].1);
    assert!(java.contains(
        "    List<Order> selectByAmountGreaterThan(@Param(\"amount\") BigDecimal amount);\n"
    ));
    for import in [
        "import org.apache.ibatis.annotations.Param;",
        "import java.util.List;",
        "import java.math.BigDecimal;",
    ] {
        assert_eq!(java.matches(import).count(), 1, "{java}");
    }
    assert_eq!(java.matches("import com.example.entity.Order;").count(), 1);
    assert!(!java.contains("java.util.Collection"));
    let xml = apply(XML, &edits[1].1);
    assert!(xml.contains("order_no, amount, id\n"), "{xml}");
    assert!(!xml.contains("extra") && !xml.contains("serial"), "{xml}");
    assert!(xml.contains("from t_order"));
    assert!(
        parse_mapper(&xml)
            .unwrap()
            .statement("selectByAmountGreaterThan")
            .is_some()
    );
    drop(host);
}

#[test]
fn a_bare_name_is_only_found_where_a_member_can_be_written() {
    let at = |needle: &str| MAPPER.find(needle).unwrap() + needle.len();
    assert!(bare_name(MAPPER, at("    selectByAmountGreater")).is_some());
    assert!(bare_name(MAPPER, at("// selectByAm")).is_none());
    assert!(bare_name(MAPPER, at("import com")).is_none());
    assert!(bare_name(MAPPER, at("int exis")).is_none());
}

#[test]
fn a_plain_mapper_takes_its_entity_and_columns_from_the_result_map() {
    let host = project();
    let mapper = "package com.example.mapper;\n\npublic interface PlainMapper {\n}\n";
    let xml = "<mapper namespace=\"com.example.mapper.PlainMapper\">\n<resultMap id=\"OrderMap\" type=\"com.example.entity.Order\">\n<id column=\"pk\" property=\"id\"/>\n<result property=\"no\" column=\"code\" jdbcType=\"VARCHAR\"/>\n</resultMap>\n</mapper>";
    let project = host::project_of("/p/src/main/java/com/example/mapper/OrderMapper.java").unwrap();
    let java = parse_java(mapper).unwrap();
    let mapping = mapping_for(&project, &java, Some(xml)).unwrap();
    assert_eq!(mapping.result_map.as_deref(), Some("OrderMap"));
    let xml = generate("selectOneById", &mapping).unwrap().xml;
    assert!(xml.contains("where\n        pk = "), "{xml}");
    assert!(xml.contains("resultMap=\"OrderMap\""));
    drop(host);
}

/// 没有 MyBatis-Plus 的实体：关联对象、查询条件和列写在同一个类里，没有任何标记。
fn members() -> (MockHost, Project) {
    let host = MockHost::install();
    host.set_project_root(Some("/p"));
    for (path, text) in [
        (
            "domain/Member",
            "package a.domain;\nimport a.enums.Level;\npublic class Member extends BaseEntity {\n  private Long memberId;\n  private String nickName;\n  private String phone;\n  private Level level;\n  private boolean checked;\n  private Dept dept;\n  private List<Role> roles;\n  private Long[] roleIds;\n  private byte[] photo;\n}",
        ),
        (
            "domain/BaseEntity",
            "package a.domain;\npublic class BaseEntity {\n  private String searchValue;\n  private String remark;\n  private Map<String, Object> params;\n}",
        ),
        ("domain/Dept", "package a.domain;\npublic class Dept {}"),
        ("enums/Level", "package a.enums;\npublic enum Level { A }"),
        (
            "common/BaseMapper",
            "package a.common;\npublic interface BaseMapper<T> {\n  int insert(T row);\n}",
        ),
    ] {
        host.add_file(&format!("/p/src/main/java/a/{path}.java"), text);
    }
    (host, host::project_of("/p/x").unwrap())
}

fn member_columns(mapper: &str, xml: Option<&str>) -> Vec<String> {
    let (_host, project) = members();
    let mapping = mapping_for(&project, &parse_java(mapper).unwrap(), xml).unwrap();
    mapping.columns.into_iter().map(|c| c.column).collect()
}

const MEMBER_MAPPER: &str = "package a.dao;\npublic interface MemberMapper {}";
const ALL_ROWS: &str = "<result column=\"nick_name\" property=\"nickName\"/><result column=\"mobile\" property=\"phone\"/><result column=\"level\" property=\"level\"/>";

fn member_map(rows: &str) -> String {
    format!(
        "<mapper namespace=\"a.dao.MemberMapper\"><resultMap id=\"MemberResult\" type=\"Member\"><id column=\"member_id\" property=\"memberId\"/>{rows}<association property=\"dept\" column=\"dept_id\" select=\"a.dao.DeptMapper.selectById\"/></resultMap></mapper>"
    )
}

#[test]
fn a_result_map_that_lists_everything_names_the_columns() {
    let columns = ["member_id", "nick_name", "mobile", "level"];
    let xml = member_map(ALL_ROWS);
    assert_eq!(member_columns(MEMBER_MAPPER, Some(&xml)), columns);
    // 同名的列可以不写，SQL 里用到了就也是列；差下划线的不会自动对应，多半是别的表的。
    let sql = "<select id=\"list\">select m.REMARK, r.search_value from member m</select></mapper>";
    let with_sql = member_columns(MEMBER_MAPPER, Some(&xml.replace("</mapper>", sql)));
    assert_eq!(with_sql, [&columns[..], &["remark"]].concat());
    // 从别的 resultMap 继承来的也算。
    let detail = "<resultMap id=\"MemberDetail\" type=\"a.domain.Member\" extends=\"a.dao.MemberMapper.MemberResult\"><collection property=\"roles\" ofType=\"Role\"/></resultMap><resultMap id=\"MemberResult\"";
    let xml = xml.replace("<resultMap id=\"MemberResult\"", detail);
    assert_eq!(member_columns(MEMBER_MAPPER, Some(&xml)), columns);
    // 继承自别的文件时看不全，只能去掉存不进列里的。
    let xml = member_map(ALL_ROWS).replace("type=\"Member\"", "type=\"Member\" extends=\"b.Base\"");
    let columns = member_columns(MEMBER_MAPPER, Some(&xml));
    assert!(columns.contains(&"mobile".into()) && columns.contains(&"remark".into()));
    assert!(!columns.contains(&"roles".into()), "{columns:?}");
}

/// 只写了几个字段的 resultMap，其余的靠 MyBatis 自动对应，不能当作不是列。
#[test]
fn columns_a_short_result_map_leaves_out_are_kept() {
    let xml = member_map(
        "<result column=\"mobile\" property=\"phone\"/><result column=\"level\" property=\"level\"/>",
    );
    let columns = [
        "member_id",
        "nick_name",
        "mobile",
        "level",
        "checked",
        "photo",
        "search_value",
        "remark",
    ];
    assert_eq!(member_columns(MEMBER_MAPPER, Some(&xml)), columns);
}

const OWN_BASE_MAPPER: &str = "package a.dao;\nimport a.common.BaseMapper;\nimport a.domain.Member;\npublic interface MemberMapper extends BaseMapper<Member> {\n  selectBy\n}";

/// 不是列的属性不提示；写了要说明为什么，「和属性一致」说不通。
#[test]
fn a_property_that_is_not_a_column_is_not_offered() {
    let (host, project) = members();
    let path = "/p/src/main/java/a/dao/MemberMapper.java";
    host.add_file(
        "/p/src/main/resources/mapper/MemberMapper.xml",
        &member_map(ALL_ROWS),
    );
    host.open_editor(path, "java", OWN_BASE_MAPPER, &[]);
    let doc = host.provider_document().unwrap();
    let java = parse_java(&doc.text).unwrap();
    let at = doc.text.find("selectBy").unwrap() + "selectBy".len();
    let items = completion(&doc, &java, at);
    let offers = |part: &str| items.iter().any(|item| item.label.contains(part));
    assert!(offers("Phone") && !offers("Dept") && !offers("SearchValue"));
    for (name, reason) in [
        ("selectByDept", "dept 不是列"),
        ("selectPhoneByDeptIn", "dept 不是列"),
        // 名字本身就不对，不能怪到 dept 头上。
        ("selectByDeptName", "要与 Member 的属性一致"),
    ] {
        let source = OWN_BASE_MAPPER.replace("selectBy", name);
        let error = edits(&project, path, &source, name).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
    // `#{}` 里可以用全部属性。
    let all = entity_mapping(&project, "a.domain.Member").unwrap();
    assert_eq!(all.columns.len(), 12);
}

#[test]
fn a_base_mapper_of_the_project_is_not_mybatis_plus() {
    let columns = member_columns(OWN_BASE_MAPPER, None);
    for field in ["dept", "roles", "role_ids", "params"] {
        assert!(!columns.contains(&field.to_owned()), "{columns:?}");
    }
    assert!(columns.contains(&"level".to_owned()), "{columns:?}");
    // MyBatis-Plus 把没标 `exist = false` 的字段都当作列，resultMap 没写的也一样。
    let plus = OWN_BASE_MAPPER.replace("a.common.", "com.baomidou.mybatisplus.core.mapper.");
    let xml = member_map("<result column=\"level\" property=\"level\"/>");
    assert_eq!(member_columns(&plus, Some(&xml)).len(), 12);
}

#[test]
fn annotation_sql_is_one_line_and_scripted_when_dynamic() {
    let sql = |name| annotation_sql(name, &blog()).unwrap();
    assert_eq!(
        sql("selectByAge"),
        "select id, title, content, money, age, create_time from t_blog where age = #{age,jdbcType=NUMERIC}"
    );
    assert!(sql("deleteByIdIn").starts_with("<script>delete from t_blog where id in <foreach"));
}
