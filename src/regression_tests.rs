//! 跨模块的回归测试：输入到一半的代码、已有文件、重命名。
use openidea_plugin::indexing::{Document, DocumentIndexer};
use openidea_plugin::mock::MockHost;
use openidea_plugin::{Project, host};

use crate::codegen::{ensure_mapper_xml, generate_statement_edits};
use crate::java::parse_java;
use crate::smartjpa::{generate, mapping_for};

const JAVA: &str = "/p/src/main/java/a/dao/OrderMapper.java";
const XML: &str = "/p/src/main/resources/mapper/OrderMapper.xml";
const MAPPER: &str = "package a.dao;\nimport a.entity.Order;\npublic interface OrderMapper extends BaseMapper<Order> {\n  Order selectOneByOrderNo(String orderNo);\n}";
const ENTITY: &str = "package a.entity;\n@TableName(\"t_order\")\npublic class Order {\n  @TableId\n  private Long id;\n  private String orderNo;\n}";

fn project() -> (MockHost, Project) {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file("/p/src/main/java/a/entity/Order.java", ENTITY);
    mock.add_file(JAVA, MAPPER);
    (mock, host::project_of(JAVA).unwrap())
}

#[test]
fn full_width_punctuation_never_panics() {
    for source in [
        "package a;；\npublic interface M {}",
        "public interface M {\n  List<User> list(String name，);\n}",
        "public interface M {\n  List<User> list(String name, Integer age，);\n}",
        "public class M {\n  private String，name;\n}",
        "public class M {\n  private String name;；private int age;\n}",
    ] {
        parse_java(source);
    }
    // 每个位置都插一次，也包括删掉后半截的情况。
    let source = "package a.b;\nimport java.util.List;\n@Mapper\npublic interface UserMapper extends BaseMapper<User> {\n  // 说明\n  @Select(\"select 1\")\n  List<User> list(@Param(\"q\") Query q, int... n);\n  default int one() { return 1; }\n}\nclass User { private String name = \"a\", b; @TableId Long id; }\n";
    for (at, _) in source.char_indices() {
        for typed in ["，", "；", "（", "）", "“", "｛", "《", "\u{3000}"] {
            let text = format!("{}{typed}{}", &source[..at], &source[at..]);
            parse_java(&text);
            parse_java(&text[..at + typed.len()]);
            crate::index::MybatisIndexer.index(&Document {
                path: "/p/UserMapper.java".into(),
                text,
                symbols: Default::default(),
            });
        }
    }
}

#[test]
fn members_after_a_full_width_mark_are_still_read() {
    let java = parse_java("public class M {private String a;private int b;}").unwrap();
    let names: Vec<_> = java.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
}

#[test]
fn an_unusable_mapper_xml_is_never_replaced() {
    for (existing, reason) in [
        (
            "<mapper namespace=\"old.dao.OrderMapper\">\n<select id=\"mine\">select 1</select>\n</mapper>",
            "old.dao.OrderMapper",
        ),
        (
            "<mapper namespace=\"a.dao.OrderMapper\">\n<select id=\"mine\">select 1 where a < 3</select>\n</mapper>",
            "语法错误",
        ),
    ] {
        let (mock, project) = project();
        mock.add_file(XML, existing);
        let java = parse_java(MAPPER).unwrap();
        let error = ensure_mapper_xml(&project, JAVA, &java)
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason) && error.contains(XML), "{error}");
        assert!(generate_statement_edits(&project, JAVA, &java, &java.methods[0]).is_err());
        assert_eq!(project.read_file(XML).unwrap(), existing);
    }
}

#[test]
fn a_broken_xml_in_another_folder_does_not_get_a_twin() {
    let (mock, project) = project();
    let other = "/p/src/main/resources/sql/OrderMapper.xml";
    mock.add_file(
        other,
        "<mapper namespace=\"a.dao.OrderMapper\"><select id=\"x\">a < 3</select></mapper>",
    );
    let java = parse_java(MAPPER).unwrap();
    assert!(ensure_mapper_xml(&project, JAVA, &java).is_err());
    assert!(!project.exists(XML).unwrap());
    // 别的模块里同名、但属于另一个接口的 XML 不影响。
    mock.add_file(other, "<mapper namespace=\"b.dao.OrderMapper\"></mapper>");
    assert_eq!(ensure_mapper_xml(&project, JAVA, &java).unwrap(), XML);
}

#[test]
fn an_empty_xml_is_filled_in() {
    let (mock, project) = project();
    mock.add_file(XML, "\n");
    let java = parse_java(MAPPER).unwrap();
    assert_eq!(ensure_mapper_xml(&project, JAVA, &java).unwrap(), XML);
    assert!(
        project
            .read_file(XML)
            .unwrap()
            .contains("selectOneByOrderNo")
    );
}

#[test]
fn columns_of_associated_objects_are_not_the_entitys() {
    let (_mock, project) = project();
    let java = parse_java(MAPPER).unwrap();
    let xml = r#"<mapper namespace="a.dao.OrderMapper"><resultMap id="BaseResultMap" type="a.entity.Order">
        <id column="oid" property="id"/>
        <association property="user" javaType="a.entity.User">
            <id column="user_id" property="id"/>
            <collection property="roles"><id column="role_id" property="id"/></collection>
            <result column="user_no" property="orderNo"/>
        </association>
        <association property="shop" select="b" column="id"/>
        <!-- <result column="old_no" property="orderNo"/> -->
        <result column="no" property="orderNo"/>
    </resultMap></mapper>"#;
    let mapping = mapping_for(&project, &java, Some(xml)).unwrap();
    let sql = generate("deleteById", &mapping).unwrap().xml;
    assert!(sql.contains("oid = #{id"), "{sql}");
    let sql = generate("selectByOrderNo", &mapping).unwrap().xml;
    assert!(
        sql.contains("where\n        no = ") || sql.contains(" no = #{orderNo"),
        "{sql}"
    );
}

/// 宿主重命名时会替换同名关联的整个表达式，所以占位符不能登记成关联。
#[test]
fn placeholders_are_not_rename_targets() {
    let _mock = MockHost::install();
    let text = "<mapper namespace=\"a.M\"><update id=\"up\">update t set n = #{user.name} where id = #{user.id}</update></mapper>";
    let edges = crate::index::MybatisIndexer.index(&Document {
        path: "/p/M.xml".into(),
        text: text.into(),
        symbols: Default::default(),
    });
    assert_eq!(edges.references.len(), 1, "只有语句 id");
}
