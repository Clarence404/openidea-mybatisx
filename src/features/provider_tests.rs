use crate::features::inspections::java_diagnostics;
use crate::features::provider::FeatureProvider;
use crate::syntax::java::parse_java;
use crate::syntax::text::range;
use crate::syntax::xml::parse_mapper;
use openidea_plugin::Range;
use openidea_plugin::mock::MockHost;
use openidea_plugin::providers::Document;
use openidea_plugin::providers::Providers;

#[test]
fn java_method_word_matches_statement_id() {
    let java = concat!(
        "package com.nrxt.sdcc.mapper.area;\n\n",
        "import com.nrxt.sdcc.entity.po.area.ProvincePo;\n",
        "import org.apache.ibatis.annotations.Mapper;\n",
        "import java.util.List;\n\n",
        "/**\n * 省市业务mapper\n *\n * @author tangwei\n */\n",
        "@Mapper\npublic interface AreaMapper {\n",
        "    List<ProvincePo> selectProvince();\n}\n"
    );
    let ty = parse_java(java).unwrap();
    assert!(ty.is_mapper(), "应识别为 Mapper");
    // 类型前的注解必须能被解析出来，否则 Mapper 识别与跳转都会失效。
    assert_eq!(ty.annotations.len(), 1);
    assert_eq!(ty.annotations[0].name, "Mapper");
    assert_eq!(ty.methods.len(), 1);
    assert_eq!(ty.methods[0].name, "selectProvince");
    let xml = "<mapper namespace=\"com.x.AreaMapper\">\n  <select id=\"selectProvince\">x</select>\n</mapper>";
    let parsed = parse_mapper(xml).unwrap();
    assert!(parsed.statement("selectProvince").is_some());
}

#[test]
fn mapper_completion_and_missing_statement_diagnostic() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/project"));
    mock.add_file(
        "/project/Demo.java",
        "package example;\npublic class Demo {\n  @TableId\n  private Long id;\n}",
    );
    let source = "package example;\n@Mapper public interface DemoMapper extends BaseMapper<Demo> {\n  void findById(Long id);\n  selectB\n}";
    mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
    let doc = mock.provider_document().unwrap();
    let at = source.find("selectB").unwrap() + "selectB".len();
    let list = FeatureProvider.completion_list(
        &doc,
        crate::syntax::text::range(source, at, at).start,
        None,
    );
    assert!(list.incomplete);
    assert!(list.items.iter().any(|item| item.label == "selectBy"));
    let diagnostics = java_diagnostics(&doc);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.message.contains("findById"))
    );
}

#[test]
fn param_action_resolves_to_editor_edits() {
    let mock = MockHost::install();
    let source =
        "package example;\n@Mapper interface DemoMapper { void find(String name, int age); }";
    mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
    let doc = mock.provider_document().unwrap();
    let caret =
        crate::syntax::text::range(source, source.find("find(").unwrap(), source.len()).start;
    let actions = FeatureProvider.code_actions(&doc, Range::new(caret, caret));
    let action = actions
        .into_iter()
        .find(|action| action.title.contains("@Param"))
        .unwrap();
    let resolved = FeatureProvider.resolve_code_action(&doc, action).unwrap();
    assert!(!resolved.edits.is_empty());
}

#[test]
fn placeholders_complete_inside_embedded_sql() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file(
        "/p/a/DemoMapper.java",
        "package a;\npublic interface DemoMapper {\n  int f(Long key);\n}",
    );
    let xml = "<mapper namespace=\"a.DemoMapper\">\n<update id=\"f\">update t where id = #{k}</update></mapper>";
    mock.add_file("/p/M.xml", xml);
    let at = xml.find("#{k").unwrap() + 3;
    let doc = Document {
        path: "/p/M.xml".into(),
        language: "sql".into(),
        version: 1,
        text: xml.replace(|c| c != '\n', " "),
    };
    let items = FeatureProvider.completion(&doc, range(xml, at, at).start, None);
    let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["key"]);
}

#[test]
fn typed_call_jumps_from_service_to_xml_statement() {
    let mock = MockHost::install();
    let mapper_path = "/project/src/main/java/example/UserMapper.java";
    let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
    mock.add_file(
        mapper_path,
        "package example;\n@Mapper public interface UserMapper { User findByName(String name); }\n",
    );
    mock.add_file(
        xml_path,
        "<mapper namespace=\"example.UserMapper\"><select id=\"findByName\">SELECT * FROM t</select></mapper>",
    );
    let service = "package example;\npublic class UserService {\n  private UserMapper userMapper;\n  void run(String name) { userMapper.findByName(name); }\n}\n";
    mock.open_editor(
        "/project/src/main/java/example/UserService.java",
        "java",
        service,
        &[],
    );
    let doc = mock.provider_document().unwrap();
    let at = crate::syntax::text::range(
        service,
        service.find("findByName").unwrap() + 1,
        service.len(),
    )
    .start;
    let locations = FeatureProvider.definition(&doc, at);
    assert!(
        locations.iter().any(|location| location.path == xml_path),
        "应跳转到 XML 语句，实际：{locations:?}"
    );
}

#[test]
fn result_map_property_jumps_to_entity_field() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/src/main/java/example/UserMapper.java",
        "package example;\n@Mapper public interface UserMapper { User findById(Long id); }\n",
    );
    let entity_path = "/project/src/main/java/example/User.java";
    mock.add_file(
        entity_path,
        "package example;\npublic class User {\n  private String userName;\n}\n",
    );
    let text = concat!(
        "<mapper namespace=\"example.UserMapper\">\n",
        "  <resultMap id=\"BaseResultMap\" type=\"example.User\">\n",
        "    <result column=\"user_name\" property=\"userName\"/>\n",
        "  </resultMap>\n",
        "  <select id=\"findById\" resultMap=\"BaseResultMap\">SELECT * FROM t</select>\n",
        "</mapper>"
    );
    mock.open_editor(
        "/project/src/main/resources/mapper/UserMapper.xml",
        "xml",
        text,
        &[],
    );
    let doc = mock.provider_document().unwrap();
    let at = crate::syntax::text::range(
        text,
        text.find("property=\"userName\"").unwrap() + 12,
        text.len(),
    )
    .start;
    let locations = FeatureProvider.definition(&doc, at);
    assert!(
        locations
            .iter()
            .any(|location| location.path == entity_path),
        "property 应跳转到实体字段，实际：{locations:?}"
    );
}

#[test]
fn generate_statement_code_action_returns_xml_insert_edit() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/src/main/java/example/UserMapper.java",
        "package example;\n@Mapper public interface UserMapper { User findByName(String name); }\n",
    );
    let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
    mock.add_file(
        xml_path,
        "<mapper namespace=\"example.UserMapper\">\n</mapper>",
    );
    let java = "package example;\n@Mapper public interface UserMapper {\n  User findByName(String name);\n}\n";
    mock.open_editor(
        "/project/src/main/java/example/UserMapper.java",
        "java",
        java,
        &[],
    );
    let doc = mock.provider_document().unwrap();
    let caret =
        crate::syntax::text::range(java, java.find("findByName").unwrap() + 1, java.len()).start;
    let actions = FeatureProvider.code_actions(&doc, Range::new(caret, caret));
    let action = actions
        .into_iter()
        .find(|action| action.data.as_deref() == Some("generate-xml:findByName"))
        .expect("应提供生成 XML 语句的代码操作");
    let resolved = FeatureProvider.resolve_code_action(&doc, action).unwrap();
    assert_eq!(resolved.edits.len(), 1);
    assert_eq!(resolved.edits[0].0, xml_path);
    assert!(resolved.edits[0].1[0].text.contains("id=\"findByName\""));
}
