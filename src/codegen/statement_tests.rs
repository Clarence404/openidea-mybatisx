use crate::codegen::statement::{ensure_mapper_xml, generate_statement_edits, param_edits};
use crate::syntax::java::parse_java;
use crate::syntax::xml::parse_mapper;
use openidea_plugin::host;
use openidea_plugin::mock::MockHost;

const ORDER: &str = "package a.entity;\nimport java.math.BigDecimal;\npublic class Order {\n  @TableId\n  private Long id;\n  private String orderNo;\n}";

#[test]
fn existing_mapper_xml_is_reused_instead_of_overwritten() {
    let mock = MockHost::install();
    let project = mock.invocation().project().unwrap();
    let java =
        parse_java("package example; @Mapper interface DemoMapper { void find(); }").unwrap();
    mock.add_file(
        "mapper/DemoMapper.xml",
        "<mapper namespace=\"example.DemoMapper\"></mapper>",
    );
    let path = ensure_mapper_xml(&project, "src/DemoMapper.java", &java).unwrap();
    assert_eq!(
        project.read_file(&path).unwrap(),
        "<mapper namespace=\"example.DemoMapper\"></mapper>"
    );
}

#[test]
fn generate_statement_edits_appends_into_existing_xml() {
    let mock = MockHost::install();
    mock.add_file(
        "src/main/resources/mapper/DemoMapper.xml",
        "<mapper namespace=\"example.DemoMapper\">\n</mapper>",
    );
    let project = mock.invocation().project().unwrap();
    let java =
        parse_java("package example; @Mapper interface DemoMapper { int deleteById(Long id); }")
            .unwrap();
    let method = &java.methods[0];
    let (path, edits) = generate_statement_edits(
        &project,
        "src/main/java/example/DemoMapper.java",
        &java,
        method,
    )
    .unwrap();
    assert!(path.ends_with("DemoMapper.xml"));
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0].text.contains("<delete id=\"deleteById\""),
        "{}",
        edits[0].text
    );
    // 没有实体推不出表名，只给标签；delete 不能带 resultType。
    assert!(
        edits[0]
            .text
            .contains("<delete id=\"deleteById\">\n        <!-- TODO")
    );
}

#[test]
fn generate_statement_edits_creates_missing_xml() {
    let mock = MockHost::install();
    let project = mock.invocation().project().unwrap();
    let java =
        parse_java("package example; @Mapper interface OrderMapper { Order selectById(Long id); }")
            .unwrap();
    let method = &java.methods[0];
    let (path, edits) = generate_statement_edits(
        &project,
        "src/main/java/example/OrderMapper.java",
        &java,
        method,
    )
    .unwrap();
    assert!(edits.is_empty(), "新建 XML 时内容已写入，不应返回编辑");
    assert_eq!(path, "src/main/resources/mapper/OrderMapper.xml");
    let text = project.read_file(&path).unwrap();
    assert!(text.contains("namespace=\"example.OrderMapper\""));
    assert!(text.contains("id=\"selectById\""));
}

#[test]
fn a_new_xml_goes_next_to_its_siblings_in_another_module() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file("/p/api/order/src/main/java/a/entity/Order.java", ORDER);
    let mapper = "package a.dao;\nimport a.entity.Order;\nimport a.dto.Row;\npublic interface OrderMapper extends BaseMapper<Order> {\n  Order selectOneByOrderNo(String orderNo);\n  List<Row> pageRows(Long id);\n  int closeAll(Long id);\n  int updateFlag(Long id);\n}";
    let path = "/p/api/order/src/main/java/a/dao/OrderMapper.java";
    mock.add_file(path, mapper);
    mock.add_file(
        "/p/order/src/main/resources/mapper/order/UserMapper.xml",
        "<mapper namespace=\"a.dao.UserMapper\"></mapper>",
    );
    mock.on_search(|query, _| {
        assert_eq!(query.include, ["*.xml"]);
        let hit = |path: &str| openidea_plugin::TextMatch {
            location: openidea_plugin::Location {
                path: path.into(),
                range: Default::default(),
            },
            line: String::new(),
        };
        Ok(openidea_plugin::TextSearch {
            matches: if query.pattern == "namespace=\"a.dao." {
                vec![
                    hit("/p/order/target/classes/mapper/order/UserMapper.xml"),
                    hit("/p/order/src/main/resources/mapper/order/UserMapper.xml"),
                ]
            } else {
                Vec::new()
            },
            limit_hit: false,
        })
    });
    let project = host::project_of(path).unwrap();
    let java = parse_java(mapper).unwrap();
    let xml_path = ensure_mapper_xml(&project, path, &java).unwrap();
    assert_eq!(
        xml_path,
        "/p/order/src/main/resources/mapper/order/OrderMapper.xml"
    );
    let xml = project.read_file(&xml_path).unwrap();
    for part in [
        "<id column=\"id\" property=\"id\"/>",
        "<result column=\"order_no\" property=\"orderNo\"/>",
        "<select id=\"selectOneByOrderNo\" resultMap=\"BaseResultMap\">",
        "order_no = #{orderNo,jdbcType=VARCHAR}",
        "<select id=\"pageRows\" resultType=\"a.dto.Row\">",
        "<update id=\"updateFlag\">",
    ] {
        assert!(xml.contains(part), "{part} not in\n{xml}");
    }
    assert!(parse_mapper(&xml).unwrap().statements.len() == 4);
}

#[test]
fn a_new_xml_without_siblings_goes_to_the_mapper_module() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    let mapper = "package a.dao;\npublic interface OrderMapper {}";
    let path = "/p/order/src/main/java/a/dao/OrderMapper.java";
    mock.add_file(path, mapper);
    let project = host::project_of(path).unwrap();
    let java = parse_java(mapper).unwrap();
    assert_eq!(
        ensure_mapper_xml(&project, path, &java).unwrap(),
        "/p/order/src/main/resources/mapper/OrderMapper.xml"
    );
}

#[test]
fn param_annotations_keep_the_spacing_and_bring_their_import() {
    let source = "package a;\n\npublic interface M {\n  int f(IPage<A> page, Long id, @Param(\"x\") String x);\n}";
    let java = parse_java(source).unwrap();
    let mut edits = param_edits(source, &java, &java.methods[0]);
    edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.character)));
    let mut out = source.to_owned();
    for edit in &edits {
        let at = openidea_plugin::text::offset(&out, edit.range.start).unwrap();
        out.insert_str(at, &edit.text);
    }
    assert!(
        out.contains("f(IPage<A> page, @Param(\"id\") Long id, @Param(\"x\") String x)"),
        "{out}"
    );
    assert_eq!(
        out.matches("import org.apache.ibatis.annotations.Param;")
            .count(),
        1
    );
}
