use crate::features::completion::xml_completion;
use openidea_plugin::mock::MockHost;

/// 把 `|` 当作光标，返回演示 Mapper XML 在该处的提示。
fn xml_labels(statement: &str) -> Vec<String> {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file(
        "/p/a/Order.java",
        "package a;\npublic class Order {\n  private Long id;\n  private String orderNo;\n}",
    );
    mock.add_file("/p/a/OrderMapper.java", "package a;\npublic interface OrderMapper extends BaseMapper<Order> {\n  int close(@Param(\"key\") Long id);\n  int save(Order order);\n  int all(List<Order> list);\n}");
    let source = format!("<mapper namespace=\"a.OrderMapper\">\n{statement}\n</mapper>");
    let at = source.find('|').unwrap();
    let source = source.replacen('|', "", 1);
    mock.open_editor("/p/OrderMapper.xml", "xml", &source, &[]);
    let doc = mock.provider_document().unwrap();
    xml_completion(&doc, at)
        .into_iter()
        .map(|i| i.label)
        .collect()
}

#[test]
fn placeholders_offer_the_statement_parameters() {
    let close = |body: &str| {
        xml_labels(&format!(
            "<update id=\"close\">\n  update t where id = {body}\n</update>"
        ))
    };
    assert_eq!(close("#{k|}"), ["key"]);
    assert_eq!(close("#{|}"), ["key"]);
    assert_eq!(close("#{|"), ["key"]);
    assert_eq!(close("#{key} and x = |"), Vec::<String>::new());
    let save = xml_labels("<insert id=\"save\">\n insert into t values (#{|})\n</insert>");
    assert_eq!(save, ["id", "orderNo"]);
    let all = xml_labels(
        "<insert id=\"all\">\n<foreach collection=\"list\" item=\"it\">\n(#{|})\n</foreach>\n</insert>",
    );
    assert!(
        all.contains(&"it".to_owned()) && all.contains(&"it.orderNo".to_owned()),
        "{all:?}"
    );
}

#[test]
fn result_map_properties_offer_the_entity_fields() {
    let of = |tag: &str| {
        xml_labels(&format!(
            "<resultMap id=\"m\" type=\"a.Order\">\n  {tag}\n</resultMap>"
        ))
    };
    assert_eq!(
        of("<result column=\"x\" property=\"o|\"/>"),
        ["id", "orderNo"]
    );
    assert_eq!(of("<result column=\"|\"/>"), ["id", "order_no"]);
}

#[test]
fn xml_completion_offers_project_class_names() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file("/p/m/src/main/java/a/b/UserDto.java", "");
    let source =
        "<mapper namespace=\"a.M\">\n<select id=\"x\" resultType=\"User\"></select></mapper>";
    mock.open_editor("/p/M.xml", "xml", source, &[]);
    let doc = mock.provider_document().unwrap();
    let items = xml_completion(&doc, source.find("User").unwrap() + 4);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "UserDto");
    assert_eq!(items[0].insert_text, "a.b.UserDto");
}
