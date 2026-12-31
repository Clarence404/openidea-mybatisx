use crate::features::actions::{java_code_actions, xml_gutter_actions};
use openidea_plugin::language_features::Document as LanguageDocument;
use openidea_plugin::mock::MockHost;

#[test]
fn a_bare_method_name_offers_the_smart_sql_action() {
    let mock = MockHost::install();
    let source =
        "package example.mapper;\npublic interface DemoMapper {\n  selectById\n  int other();\n}";
    mock.open_editor("/project/DemoMapper.java", "java", source, &[]);
    let doc = mock.provider_document().unwrap();
    let at = source.find("selectById").unwrap() + 3;
    let actions = java_code_actions(&doc, crate::syntax::text::range(source, at, at));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data.as_deref(), Some("smart-sql:selectById"));
}

#[test]
fn xml_gutter_actions_only_attach_to_select_statements() {
    let text = concat!(
        "<mapper namespace=\"example.DemoMapper\">\n",
        "  <select id=\"findUser\">SELECT 1</select>\n",
        "  <insert id=\"insertUser\">INSERT INTO t VALUES (1)</insert>\n",
        "  <update id=\"updateUser\">UPDATE t SET a = 1</update>\n",
        "  <delete id=\"deleteUser\">DELETE FROM t</delete>\n",
        "</mapper>"
    );
    let doc = LanguageDocument {
        path: "/project/DemoMapper.xml".into(),
        language: "xml".into(),
        version: 1,
        text: text.into(),
    };
    let actions = xml_gutter_actions(&doc);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].argument.as_deref(), Some("findUser"));
    assert_eq!(actions[0].command, "run-sql-statement");
}
