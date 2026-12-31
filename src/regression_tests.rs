//! 跨模块的回归测试：输入到一半的代码、已有文件、重命名、命令。
use openidea_plugin::indexing::{Document, DocumentIndexer};
use openidea_plugin::mock::MockHost;
use openidea_plugin::providers::{CodeAction, Providers};
use openidea_plugin::{Error, Plugin, Project, host};
use serde_json::Value;

use crate::codegen::method_name::mapping::mapping_for;
use crate::codegen::method_name::sql::generate;
use crate::codegen::statement::{ensure_mapper_xml, generate_statement_edits};
use crate::syntax::java::parse_java;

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
            crate::features::index::MybatisIndexer.index(&Document {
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
    let edges = crate::features::index::MybatisIndexer.index(&Document {
        path: "/p/M.xml".into(),
        text: text.into(),
        symbols: Default::default(),
    });
    assert_eq!(edges.references.len(), 1, "只有语句 id");
}

// ---------------------------------------------------------------- 命令做了什么、为什么没做成，都要看得到

/// 运行一个命令。宿主不显示它返回的文字，所以不该返回。
fn run(mock: &MockHost, id: &str) -> Result<(), Error> {
    let told = super::MybatisX::default().run_command(id, &mock.invocation(), None)?;
    assert_eq!(told, None, "{id}");
    Ok(())
}

/// 命令打开面板后发给它的消息。
fn shown(mock: &MockHost) -> Value {
    assert_eq!(mock.revealed_views(), ["mybatis"]);
    let messages = mock.view_messages();
    let (view, message) = messages.last().unwrap();
    assert_eq!(view, "mybatis");
    let message: Value = serde_json::from_str(message).unwrap();
    assert_eq!(message["op"], "show");
    message
}

#[test]
fn a_statement_is_previewed_in_the_panel() {
    let mock = MockHost::install();
    let xml = "<mapper namespace=\"a.M\">\n<select id=\"list\">\n  select * from t\n  <if test=\"name != null\">where name = #{name}</if>\n</select>\n</mapper>";
    mock.open_editor("/project/M.xml", "xml", xml, &[(3, 4, 3, 4)]);
    mock.set_clipboard(Some("mine"), None);
    run(&mock, "preview-statement").unwrap();
    let message = shown(&mock);
    for (key, value) in [
        ("tab", "dynamicsql"),
        ("path", "/project/M.xml"),
        ("namespace", "a.M"),
        ("id", "list"),
        ("kind", "select"),
        ("sql", "select * from t\n  where name = #{name}"),
    ] {
        assert_eq!(message[key], value, "{key}");
    }
    assert!(message["body"].as_str().unwrap().contains("<if test="));
    assert_eq!(message["error"], Value::Null);
    assert_eq!(mock.clipboard().as_deref(), Some("mine"));
}

#[test]
fn a_statement_that_cannot_be_previewed_says_why_in_the_panel() {
    let mock = MockHost::install();
    let xml = "<mapper namespace=\"a.M\">\n<select id=\"list\">select <include refid=\"b.Other.cols\"/> from t</select>\n</mapper>";
    mock.open_editor("/project/M.xml", "xml", xml, &[(1, 20, 1, 20)]);
    run(&mock, "preview-statement").unwrap();
    let message = shown(&mock);
    assert_eq!(message["sql"], Value::Null);
    let error = message["error"].as_str().unwrap();
    assert!(error.contains("b.Other.cols"), "{error}");
}

#[test]
fn a_copied_log_is_restored_in_the_panel() {
    let mock = MockHost::install();
    let log = "==>  Preparing: SELECT ?\n==>  Preparing: SELECT * FROM t WHERE id = ?\n==> Parameters: 1(Integer)\n";
    mock.set_clipboard(Some(log), None);
    run(&mock, "convert-clipboard-log").unwrap();
    let message = shown(&mock);
    assert_eq!(message["tab"], "sqllog");
    assert_eq!(message["raw"], log);
    assert_eq!(mock.clipboard().as_deref(), Some(log));

    // 不是日志时直接说，不打开面板。
    let mock = MockHost::install();
    mock.set_clipboard(Some("hello"), None);
    let error = run(&mock, "convert-clipboard-log").unwrap_err();
    assert!(error.to_string().contains("没有找到"), "{error}");
    assert!(mock.revealed_views().is_empty());
}

#[test]
fn a_copied_name_is_shown() {
    let mock = MockHost::install();
    mock.open_editor("/project/a.sql", "sql", "user_name", &[(0, 0, 0, 9)]);
    run(&mock, "to-lower-camel").unwrap();
    assert_eq!(mock.clipboard().as_deref(), Some("userName"));
    let told: Vec<_> = mock.notifications().into_iter().map(|n| n.body).collect();
    assert_eq!(told, ["已复制：userName"]);
}

/// 安装时没有勾选任何可选权限的项目，打开着 Mapper。
fn without_permissions() -> MockHost {
    let required = ["project.read", "editor.read", "editor.write", "storage"];
    let mock = MockHost::install().with_capabilities(&required);
    mock.set_project_root(Some("/p"));
    mock.add_file("/p/src/main/java/a/entity/Order.java", ENTITY);
    mock.open_editor(JAVA, "java", MAPPER, &[(3, 8, 3, 26)]);
    mock
}

/// 只通知一次：缺哪一项、用来做什么，点按钮去允许。
fn assert_asks_for(mock: &MockHost, capability: &str, action: &str) {
    let told = mock.notifications_with_actions();
    assert_eq!((told.len(), mock.notifications().len()), (1, 1), "{action}");
    let text = &told[0].notification.body;
    assert!(text.contains(capability) && text.contains(action), "{text}");
    assert_eq!(told[0].actions[0].command, "open-permissions");
}

#[test]
fn a_missing_permission_is_named_and_can_be_allowed() {
    for (id, capability, action) in [
        ("generate-mapper-xml", "project.write", "写入文件"),
        ("generate-statement", "project.write", "写入文件"),
        ("to-lower-camel", "clipboard", "复制到剪贴板"),
        ("convert-clipboard-log", "clipboard.read", "读取剪贴板"),
        ("generate-code", "database.schema", "读取数据源"),
    ] {
        let mock = without_permissions();
        let error = run(&mock, id).unwrap_err();
        assert!(matches!(error, Error::Denied(_)), "{id}: {error}");
        assert_asks_for(&mock, capability, action);
    }
    // 通知里的按钮只能运行清单里声明过的命令。
    assert!(include_str!("../plugin.toml").contains("id = \"open-permissions\""));
    let mock = MockHost::install();
    run(&mock, "open-permissions").unwrap();
    assert_eq!(mock.opened_permissions(), 1);
}

/// 返回错误的话，宿主会在光标旁显示英文原文。
#[test]
fn a_quick_fix_names_the_missing_permission_too() {
    for fix in ["generate-xml", "smart-sql"] {
        let mock = without_permissions();
        let action = CodeAction {
            title: fix.into(),
            kind: None,
            preferred: false,
            edits: Vec::new(),
            data: Some(format!("{fix}:selectOneByOrderNo")),
        };
        let doc = mock.provider_document().unwrap();
        let resolved = super::MybatisX::default().resolve_code_action(&doc, action.clone());
        assert_eq!(resolved, Ok(action));
        assert_asks_for(&mock, "project.write", "写入文件");
    }
}

#[test]
fn a_refusal_that_is_not_a_missing_permission_is_passed_on() {
    let mock = MockHost::install();
    let read_only = "/p/M.xml: Access is denied. (os error 5)";
    super::explain_refusal(read_only);
    super::explain_refusal("clipboard.read (the user refused)");
    let told: Vec<_> = mock.notifications().into_iter().map(|n| n.body).collect();
    assert_eq!(told, [read_only]);
    assert!(mock.notifications_with_actions().is_empty());
}
