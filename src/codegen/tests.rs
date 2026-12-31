//! 回归测试：按方法名生成 SQL、从数据库生成代码、合并到已有实体。
use openidea_plugin::mock::MockHost;
use openidea_plugin::{
    ConnectedDataSource, DatabaseColumn, DatabaseTableRef, DatabaseTableSchema,
    DatabaseTableSummary, Project, TextEdit, host,
};

use crate::codegen::bundle::GeneratedFile;
use crate::codegen::bundle::apply_bundle;
use crate::codegen::bundle::render_bundle;
use crate::codegen::method_name::mapping::mapping_for;
use crate::codegen::method_name::sql::{annotation_sql_for, generate};
use crate::codegen::settings::GenSettings;
use crate::codegen::statement::change_file;
use crate::codegen::statement::ensure_mapper_xml;
use crate::codegen::statement::generate_statement_command;
use crate::codegen::statement::param_edits;
use crate::codegen::table::KeyType;
use crate::codegen::table::Table;
use crate::codegen::templates;
use crate::syntax::dialect::Dialect;
use crate::syntax::java::parse_java;

const MAPPER_PATH: &str = "/p/src/main/java/a/dao/OrderMapper.java";
const XML_PATH: &str = "/p/src/main/resources/mapper/OrderMapper.xml";
const ENTITY: &str = "package a.entity;\n@TableName(\"t_order\")\npublic class Order {\n  @TableId\n  private Long id;\n  private String orderNo;\n  private Integer status;\n}";

fn project() -> (MockHost, Project) {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    let project = host::project_of("/p/x").unwrap();
    (mock, project)
}

fn with_entity(entity: &str) -> (MockHost, Project) {
    let (mock, project) = project();
    mock.add_file("/p/src/main/java/a/entity/Order.java", entity);
    (mock, project)
}

fn mapper(methods: &str) -> String {
    format!(
        "package a.dao;\nimport a.entity.Order;\npublic interface OrderMapper extends BaseMapper<Order> {{\n{methods}\n}}"
    )
}

/// 新建的 Mapper XML 的内容。
fn new_xml(project: &Project, methods: &str) -> String {
    let source = mapper(methods);
    project.write_file(MAPPER_PATH, &source).unwrap();
    let java = parse_java(&source).unwrap();
    let path = ensure_mapper_xml(project, MAPPER_PATH, &java).unwrap();
    project.read_file(&path).unwrap()
}

fn sql(entity: &str, name: &str) -> String {
    let (_mock, project) = with_entity(entity);
    let mapping = crate::codegen::method_name::mapping::entity_mapping(&project, "Order").unwrap();
    let xml = generate(name, &mapping).unwrap().xml;
    xml.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn apply(text: &str, edits: &[TextEdit]) -> String {
    let mut spans: Vec<_> = edits
        .iter()
        .map(|e| {
            let at = |p| openidea_plugin::text::offset(text, p).unwrap();
            (at(e.range.start), at(e.range.end), &e.text)
        })
        .collect();
    spans.sort_by_key(|span| std::cmp::Reverse(span.0));
    let mut out = text.to_owned();
    for (start, end, new) in spans {
        out.replace_range(start..end, new);
    }
    out
}

// ---------------------------------------------------------------- 按方法名生成

#[test]
fn a_declared_method_keeps_its_own_parameter_names() {
    let (_mock, project) = with_entity(ENTITY);
    let xml = new_xml(
        &project,
        "  List<Order> selectByIdIn(@Param(\"ids\") List<Long> ids);
  List<Order> selectByStatusIn(List<Integer> values);
  List<Order> selectByOrderNoIn(String... numbers);
  List<Order> selectByOrderNoAndStatus(@Param(\"no\") String no, @Param(\"st\") Integer st);
  List<Order> selectByStatusAndOrderNo(IPage<Order> page, String orderNo, Integer status);
  int updateStatusById(Order order);
  int updateOrderNoById(@Param(\"o\") Order o);
  int insertSelective(@Param(\"row\") Order row);
  int insertBatch(List<Order> orders);",
    );
    for part in [
        "<foreach collection=\"ids\"",
        "<foreach collection=\"list\"",
        "<foreach collection=\"array\"",
        "order_no = #{no,jdbcType=VARCHAR}",
        "status = #{st,jdbcType=NUMERIC}",
        "status = #{status,jdbcType=NUMERIC}\n        AND order_no = #{orderNo,",
        "set status = #{status,jdbcType=NUMERIC}\n        where\n        id = #{id,",
        "set order_no = #{o.orderNo,jdbcType=VARCHAR}\n        where\n        id = #{o.id,",
        "<if test=\"row.status != null\">#{row.status,",
        "<foreach collection=\"list\" item=\"item\" separator=\",\">\n            (#{item.id,",
    ] {
        assert!(xml.contains(part), "{part} not in\n{xml}");
    }
    assert!(!xml.contains("TODO"), "{xml}");
}

#[test]
fn a_method_whose_parameters_do_not_fit_its_name_is_left_to_the_user() {
    let (_mock, project) = with_entity(ENTITY);
    let xml = new_xml(
        &project,
        "  List<Order> selectByStatus(OrderQuery query);
  List<Order> selectByOrderNoAndStatus(String a, String b);
  List<Order> selectByStatusAndId(@Param(\"id\") Long id, @Param(\"st\") List<Integer> st);
  List<Order> selectByStatusIn(Integer status);
  List<Order> selectByIdBeforeAndIdAfter(Order order);
  List<Order> selectAll(Long tenantId);
  int insertAll(List<Order> orders);",
    );
    assert_eq!(xml.matches("TODO").count(), 7, "{xml}");
}

/// 名字、类型都能说明参数对应谁，写的顺序不能。
#[test]
fn parameters_are_matched_by_name_then_by_type_then_in_order() {
    let (_mock, project) = with_entity(
        "package a.entity;\n@TableName(\"t_order\")\npublic class Order {\n  @TableId\n  private Long id;\n  private String orderNo;\n  private Integer status;\n  private Long buyerId;\n}",
    );
    for (method, parts) in [
        (
            "int updateStatusById(Long orderId, Integer state)",
            ["status = #{state,", "id = #{orderId,"],
        ),
        (
            "int updateStatusById(long id, int state)",
            ["status = #{state,", "id = #{id,"],
        ),
        (
            "List<Order> selectByOrderNoAndStatus(@Param(\"a\") Integer a, @Param(\"b\") String b)",
            ["order_no = #{b,", "status = #{a,"],
        ),
        (
            "List<Order> selectByBuyerIdInAndStatusIn(List<Integer> states, List<Long> buyers)",
            [
                "buyer_id in <foreach collection=\"buyers\"",
                "status in <foreach collection=\"states\"",
            ],
        ),
        (
            "List<Order> selectByIdAndBuyerId(Long buyerId, Long key)",
            ["id = #{key,", "buyer_id = #{buyerId,"],
        ),
        // 两个都是 Long，类型说明不了谁是谁。
        (
            "List<Order> selectByStatusAndBuyerId(Long a, Long b)",
            ["status = #{a,", "buyer_id = #{b,"],
        ),
        (
            "List<Order> selectByIdBetween(Long from, Long to)",
            ["between #{from,", "and #{to,"],
        ),
        (
            "List<Order> selectByIdInAndStatus(int state, List ids)",
            ["id in <foreach collection=\"ids\"", "status = #{state,"],
        ),
    ] {
        let xml = new_xml(&project, &format!("  {method};"));
        let xml = xml.split_whitespace().collect::<Vec<_>>().join(" ");
        project.write_file(XML_PATH, "").unwrap();
        for part in parts {
            assert!(xml.contains(part), "{method}: {part} not in\n{xml}");
        }
    }
}

#[test]
fn a_declared_method_keeps_its_own_return_type() {
    let (mock, project) = with_entity(ENTITY);
    mock.add_file(
        "/p/src/main/java/a/dto/OrderRow.java",
        "package a.dto;\npublic class OrderRow {}",
    );
    let xml = new_xml(
        &project,
        "  long countByStatus(Integer status);
  int countById(Long id);
  String selectOrderNoById(Long id);
  Order selectOneById(Long id);
  a.dto.OrderRow selectOneByStatus(Integer status);
  @MapKey(\"id\") Map<Long, Order> selectByStatus(Integer status);
  String selectOneByOrderNo(String orderNo);
  boolean countByOrderNo(String orderNo);",
    );
    for part in [
        "id=\"countByStatus\" resultType=\"long\"",
        "id=\"countById\" resultType=\"int\"",
        "id=\"selectOrderNoById\" resultType=\"string\"",
        "id=\"selectOneById\" resultMap=\"BaseResultMap\"",
        "id=\"selectOneByStatus\" resultType=\"a.dto.OrderRow\"",
        "id=\"selectByStatus\" resultMap=\"BaseResultMap\"",
    ] {
        assert!(xml.contains(part), "{part} not in\n{xml}");
    }
    // 整行放不进 String，数量放不进 boolean。
    assert_eq!(xml.matches("TODO").count(), 2, "{xml}");
}

/// 多数据源、数据权限的注解写在方法上，不能混进 `resultType`。
#[test]
fn annotations_on_a_method_stay_out_of_its_result_type() {
    let (_mock, project) = with_entity(ENTITY);
    let xml = new_xml(
        &project,
        "  @DS(\"slave\") List<String> listNames();
  @DataPermission({ @DataColumn(key = \"d\") })
  List<Order> selectByStatus(Integer status);
  @Options(timeout = 5) @Nullable Order selectOneById(Long id);",
    );
    for part in [
        "<select id=\"listNames\" resultType=\"string\">",
        "<select id=\"selectByStatus\" resultMap=\"BaseResultMap\">",
        "<select id=\"selectOneById\" resultMap=\"BaseResultMap\">",
    ] {
        assert!(xml.contains(part), "{part} not in\n{xml}");
    }
}

#[test]
fn a_mismatch_is_explained_and_changes_nothing() {
    let (_mock, project) = with_entity(ENTITY);
    let source = mapper("  List<Order> selectByIdIn(Long id);\n  String selectOneById(Long id);");
    for (name, reason) in [
        ("selectByIdIn", "Collection<Long> idList"),
        ("selectOneById", "返回类型 String"),
    ] {
        let error =
            crate::codegen::method_name::insert::edits(&project, MAPPER_PATH, &source, name)
                .unwrap_err()
                .to_string();
        assert!(error.contains(reason), "{error}");
        assert!(!project.exists(XML_PATH).unwrap());
    }
}

#[test]
fn annotation_sql_uses_the_declared_names_too() {
    let (_mock, project) = with_entity(ENTITY);
    let source = mapper(
        "  @Select\n  List<Order> selectByStatus(@Param(\"st\") Integer st);\n  @Select\n  List<Order> selectById(Query q);",
    );
    let java = parse_java(&source).unwrap();
    let mapping = mapping_for(&project, &java, None).unwrap();
    let sql = |i: usize| annotation_sql_for(&source, &java.methods[i], &mapping);
    assert!(sql(0).unwrap().ends_with("status = #{st,jdbcType=NUMERIC}"));
    assert_eq!(sql(1), None);
}

#[test]
fn an_xml_made_for_the_statement_is_not_reported_as_a_conflict() {
    let (mock, project) = with_entity(ENTITY);
    let source = mapper("  Order selectOneByOrderNo(String orderNo);");
    mock.add_file(MAPPER_PATH, &source);
    let edits = crate::codegen::method_name::insert::edits(
        &project,
        MAPPER_PATH,
        &source,
        "selectOneByOrderNo",
    )
    .unwrap();
    assert!(edits.is_empty());
    let xml = project.read_file(XML_PATH).unwrap();
    assert!(xml.contains("<select id=\"selectOneByOrderNo\""), "{xml}");
    assert!(mock.notifications()[0].body.contains(XML_PATH));
    let again = crate::codegen::method_name::insert::edits(
        &project,
        MAPPER_PATH,
        &source,
        "selectOneByOrderNo",
    );
    assert!(again.unwrap_err().to_string().contains("已经有"));
}

/// 空的 `<update id="updateById">` 会顶掉 MyBatis-Plus 的同名方法，之后更新不生效也不报错。
#[test]
fn a_new_xml_leaves_the_built_in_methods_to_mybatis_plus() {
    let (_mock, project) = with_entity(ENTITY);
    let xml = new_xml(
        &project,
        "  @Override\n  int updateById(@Param(\"et\") Order order);\n  int mine();",
    );
    assert!(!xml.contains("updateById"), "{xml}");
    assert!(xml.contains("id=\"mine\""), "{xml}");
}

#[test]
fn the_command_adds_a_statement_to_a_closed_xml() {
    let (mock, project) = with_entity(ENTITY);
    mock.add_file(
        XML_PATH,
        "<mapper namespace=\"a.dao.OrderMapper\">\r\n    <!-- 我的 -->\r\n</mapper>\r\n",
    );
    let source = mapper("  Order selectOneByOrderNo(String orderNo);");
    mock.open_editor(MAPPER_PATH, "java", &source, &[(3, 10, 3, 10)]);
    let message = generate_statement_command(&mock.invocation()).unwrap();
    assert!(message.starts_with("已生成语句"), "{message}");
    let xml = project.read_file(XML_PATH).unwrap();
    assert!(xml.contains("<!-- 我的 -->\r\n\r\n    <select id=\"selectOneByOrderNo\""));
    assert!(xml.ends_with("    </select>\r\n</mapper>\r\n"), "{xml}");
    assert!(!xml.replace("\r\n", "").contains('\n'), "{xml:?}");
    assert_eq!(mock.opened_locations()[0].1, 3);
}

/// 右键「生成 SQL 语句」只管光标所在的方法，不需要语句的方法说明原因，文件都不动。
#[test]
fn the_command_only_writes_a_statement_that_is_missing() {
    let xml = "<mapper namespace=\"a.dao.OrderMapper\">\n</mapper>";
    let source = mapper(
        "  @Select(\"select 1\") int one();
  @Override int updateById(Order order);
  default int two() { return 2; }
  selectByStatus

  int countAll();",
    );
    for (needle, reason) in [
        ("package a.dao", "光标不在 Mapper 方法内"),
        ("OrderMapper extends", "光标不在 Mapper 方法内"),
        ("one()", "one 的 SQL 已经写在注解里"),
        ("updateById", "updateById 由 MyBatis-Plus 提供"),
        ("two()", "two 有自己的方法体"),
        ("selectByStatus", "selectByStatus 还没有写成方法"),
    ] {
        let (mock, project) = with_entity(ENTITY);
        mock.add_file(XML_PATH, xml);
        let at = crate::syntax::text::range(&source, source.find(needle).unwrap(), 0).start;
        let caret = (at.line, at.character, at.line, at.character);
        mock.open_editor(MAPPER_PATH, "java", &source, &[caret]);
        let error = generate_statement_command(&mock.invocation())
            .unwrap_err()
            .to_string();
        assert!(error.contains(reason), "{needle}: {error}");
        assert_eq!(project.read_file(XML_PATH).unwrap(), xml, "{needle}");
        assert!(mock.opened_locations().is_empty());
    }
}

#[test]
fn the_command_opens_a_statement_in_another_xml_of_the_mapper() {
    let (mock, project) = with_entity(ENTITY);
    let own = "<mapper namespace=\"a.dao.OrderMapper\">\n</mapper>";
    let other = "<mapper namespace=\"a.dao.OrderMapper\">\n\n<select id=\"countAll\" resultType=\"int\">select 1</select>\n</mapper>";
    let other_path = "/p/src/main/resources/mapper/ext/OrderReport.xml";
    mock.add_file(XML_PATH, own);
    mock.add_file(other_path, other);
    mock.on_search(move |_, _| {
        Ok(openidea_plugin::TextSearch {
            matches: vec![openidea_plugin::TextMatch {
                location: openidea_plugin::Location {
                    path: other_path.into(),
                    range: Default::default(),
                },
                line: String::new(),
            }],
            limit_hit: false,
        })
    });
    let source = mapper("  int countAll();");
    mock.open_editor(MAPPER_PATH, "java", &source, &[(3, 8, 3, 8)]);
    generate_statement_command(&mock.invocation()).unwrap();
    assert_eq!(project.read_file(XML_PATH).unwrap(), own);
    assert_eq!(mock.opened_locations(), [(other_path.into(), 2, 0)]);
}

#[test]
fn an_open_file_is_changed_in_the_editor() {
    let (mock, project) = project();
    let text = "<mapper namespace=\"a.M\">\n</mapper>";
    mock.add_file("/p/M.xml", text);
    mock.open_editor("/p/M.xml", "xml", text, &[(0, 0, 0, 0)]);
    let edit = crate::codegen::method_name::insert::append_statement(
        text,
        "/p/M.xml",
        "    <select id=\"a\"/>",
    )
    .unwrap();
    change_file(&project, "/p/M.xml", &[edit]).unwrap();
    assert!(mock.editor_text().contains("<select id=\"a\"/>\n</mapper>"));
}

#[test]
fn logically_deleted_rows_are_left_out_and_deletes_become_updates() {
    let entity = |annotation: &str| {
        format!(
            "package a.entity;\n@TableName(\"t_order\")\npublic class Order {{\n  private Long id;\n  private Integer age;\n  {annotation}\n  private Integer deleted;\n}}"
        )
    };
    let default = entity("@TableLogic");
    let own = entity("@TableLogic(value = \"null\", delval = \"now()\")");
    for (source, name, part) in [
        (
            &default,
            "selectById",
            "where id = #{id,jdbcType=NUMERIC} AND deleted = 0 </select>",
        ),
        (
            &default,
            "selectAll",
            "from t_order where deleted = 0 </select>",
        ),
        (
            &default,
            "countByIdOrAge",
            "where (id = #{id,jdbcType=NUMERIC} OR age = #{age,jdbcType=NUMERIC}) AND deleted = 0",
        ),
        (
            &default,
            "selectByIdOrAgeInOrderByAge",
            "</foreach>) AND deleted = 0 order by age",
        ),
        (
            &default,
            "deleteById",
            "update t_order set deleted = 1 where id = #{id,jdbcType=NUMERIC} AND deleted = 0 </update>",
        ),
        (
            &default,
            "updateAgeById",
            "where id = #{id,jdbcType=NUMERIC} AND deleted = 0",
        ),
        (&own, "deleteById", "set deleted = now() where"),
        (&own, "selectById", "AND deleted is null"),
        // 名字里自己写了这一列的，照名字的意思。
        (
            &default,
            "deleteByDeletedTrue",
            "delete from t_order where deleted = true",
        ),
        (
            &default,
            "selectByDeleted",
            "where deleted = #{deleted,jdbcType=NUMERIC} </select>",
        ),
        (
            &default,
            "updateDeletedById",
            "where id = #{id,jdbcType=NUMERIC} </update>",
        ),
    ] {
        let sql = sql(source, name);
        assert!(sql.contains(part), "{name}: {part} not in {sql}");
    }
    assert!(sql(&default, "selectById").contains("<!-- 逻辑删除用的是默认值"));
    assert!(!sql(&own, "selectById").contains("<!--"));
    let boolean = default.replace("private Integer deleted", "private Boolean deleted");
    assert!(sql(&boolean, "deleteById").contains("set deleted = true where"));
    let text = own
        .replace("now()", "Y")
        .replace("null", "N")
        .replace("private Integer deleted", "private String deleted");
    assert!(sql(&text, "deleteById").contains("set deleted = 'Y' where"));
}

#[test]
fn a_note_in_the_statement_stays_out_of_annotation_sql() {
    let (_mock, project) = with_entity(
        "package a.entity;\npublic class Order {\n  private Long id;\n  @TableLogic private Integer deleted;\n}",
    );
    let mapping = crate::codegen::method_name::mapping::entity_mapping(&project, "Order").unwrap();
    let sql = crate::codegen::method_name::sql::annotation_sql("deleteById", &mapping).unwrap();
    assert!(sql.starts_with("update order set deleted = 1"), "{sql}");
}

#[test]
fn quotes_around_a_column_or_table_name_are_kept() {
    let entity = "package a.entity;\n@TableName(\"`order`\")\npublic class Order {\n  private Long id;\n  @TableField(\"`desc`\")\n  private String desc;\n  @TableField(value = \"\\\"userName\\\"\", fill = FieldFill.INSERT)\n  private String name;\n}";
    let all = sql(entity, "selectByDescOrderByName");
    assert!(
        all.contains("select id, `desc`, \"userName\" from `order`"),
        "{all}"
    );
    assert!(all.contains("where `desc` = #{desc,jdbcType=VARCHAR} order by \"userName\""));
    // resultMap 写的是结果集的列名，本来就没有引号。
    let (_mock, project) = with_entity(entity);
    let java = parse_java(&mapper("")).unwrap();
    let xml = "<mapper namespace=\"a.dao.OrderMapper\"><resultMap id=\"BaseResultMap\" type=\"a.entity.Order\"><id column=\"id\" property=\"id\"/><result column=\"DESC\" property=\"desc\"/></resultMap></mapper>";
    let mapping = mapping_for(&project, &java, Some(xml)).unwrap();
    assert!(
        generate("selectById", &mapping)
            .unwrap()
            .xml
            .contains("id, `desc`")
    );
}

#[test]
fn the_table_name_comes_from_the_annotation() {
    for (annotation, table) in [
        (
            "@TableName(autoResultMap = true, value = \"t_order\")",
            "from t_order ",
        ),
        (
            "@TableName(value = \"t_order\", schema = \"sales\")",
            "from sales.t_order ",
        ),
        ("@Table(name = \"jpa_order\")", "from jpa_order "),
        ("@Entity", "from order "),
    ] {
        let sql = sql(
            &ENTITY.replace("@TableName(\"t_order\")", annotation),
            "selectById",
        );
        assert!(sql.contains(table), "{annotation}: {sql}");
    }
    // 常量看不出是哪张表，不能拿常量名当表名。
    let (_mock, project) = with_entity(&ENTITY.replace("\"t_order\"", "Tables.ORDER"));
    let source = mapper("  Order selectOneById(Long id);");
    let error =
        crate::codegen::method_name::insert::edits(&project, MAPPER_PATH, &source, "selectOneById")
            .unwrap_err();
    assert!(error.to_string().contains("常量"), "{error}");
}

#[test]
fn single_letter_words_get_their_own_underscore_with_mybatis_plus() {
    assert_eq!(
        crate::codegen::method_name::mapping::plus_name("planAQty"),
        "plan_a_qty"
    );
    assert_eq!(
        crate::codegen::method_name::mapping::plus_name("OrderItem"),
        "order_item"
    );
    let plus = "package a.entity;\nimport com.baomidou.mybatisplus.annotation.TableId;\npublic class Order {\n  @TableId private Long id;\n  private Integer planAQty;\n}";
    assert!(sql(plus, "selectById").contains("select id, plan_a_qty from"));
    // 没用 MyBatis-Plus 时沿用原来的规则。
    let plain =
        "package a.entity;\npublic class Order {\n  private Long id;\n  private Long userID;\n}";
    assert!(sql(plain, "selectById").contains("select id, user_id from"));
}

#[test]
fn types_the_entity_does_not_import_are_imported_by_the_mapper() {
    let (mock, project) = with_entity(
        "package a.entity;\nimport java.util.*;\nimport a.enums.*;\npublic class Order extends Base {\n  private Date createTime;\n  private OrderStatus status;\n  private Level level;\n  private Kind kind;\n  private String note;\n  public enum Kind { A }\n}",
    );
    mock.add_file(
        "/p/src/main/java/a/entity/OrderStatus.java",
        "package a.entity;\npublic enum OrderStatus { A }",
    );
    mock.add_file(
        "/p/src/main/java/a/enums/Level.java",
        "package a.enums;\npublic enum Level { A }",
    );
    mock.add_file(
        XML_PATH,
        "<mapper namespace=\"a.dao.OrderMapper\">\n</mapper>",
    );
    let name = "selectByCreateTimeAndStatusAndLevelAndKindAndNote";
    let source = mapper(&format!("  {name}"));
    let edits =
        crate::codegen::method_name::insert::edits(&project, MAPPER_PATH, &source, name).unwrap();
    let java = apply(&source, &edits[0].1);
    for import in [
        "java.util.Date",
        "a.entity.OrderStatus",
        "a.enums.Level",
        "a.entity.Order.Kind",
        "java.util.List",
        "org.apache.ibatis.annotations.Param",
    ] {
        assert_eq!(
            java.matches(&format!("import {import};\n")).count(),
            1,
            "{import}\n{java}"
        );
    }
    assert!(
        !java.contains("import java.lang") && !java.contains(".*"),
        "{java}"
    );
}

#[test]
fn a_short_name_already_in_use_is_written_in_full() {
    let source = "package a;\nimport org.springframework.data.repository.query.Param;\npublic interface M {\n  int f(Long id, Long b);\n}";
    let java = parse_java(source).unwrap();
    let out = apply(source, &param_edits(source, &java, &java.methods[0]));
    assert!(
        out.contains("f(@org.apache.ibatis.annotations.Param(\"id\") Long id, @org"),
        "{out}"
    );
    assert_eq!(out.matches("import ").count(), 1);
    // 再运行一次不会重复加。
    let java = parse_java(&out).unwrap();
    assert!(param_edits(&out, &java, &java.methods[0]).is_empty());

    let (mock, project) = with_entity(ENTITY);
    mock.add_file(
        XML_PATH,
        "<mapper namespace=\"a.dao.OrderMapper\">\n</mapper>",
    );
    let source =
        mapper("  selectById").replace("import a.entity", "import x.List;\nimport a.entity");
    let edits =
        crate::codegen::method_name::insert::edits(&project, MAPPER_PATH, &source, "selectById")
            .unwrap();
    let java = apply(&source, &edits[0].1);
    assert!(java.contains("java.util.List<Order> selectById("), "{java}");
    assert!(!java.contains("import java.util.List"), "{java}");
}

#[test]
fn a_generated_result_map_is_valid() {
    let (mock, project) = with_entity(
        "package a.entity;\nimport com.baomidou.mybatisplus.extension.handlers.JacksonTypeHandler;\n@TableName(value = \"t_order\", autoResultMap = true)\npublic class Order extends BaseEntity {\n  @TableField(typeHandler = JacksonTypeHandler.class)\n  private List<String> tags;\n}",
    );
    mock.add_file(
        "/p/src/main/java/a/entity/BaseEntity.java",
        "package a.entity;\npublic class BaseEntity {\n  @TableId\n  private Long id;\n}",
    );
    let xml = new_xml(
        &project,
        "  int insertAll(Order order);\n  List<Order> page(Query q);\n  List<Order> page(Query q, RowBounds bounds);",
    );
    // `<id>` 必须在 `<result>` 前面。
    assert!(
        xml.find("<id column=\"id\"").unwrap() < xml.find("<result ").unwrap(),
        "{xml}"
    );
    let handler = "com.baomidou.mybatisplus.extension.handlers.JacksonTypeHandler";
    assert!(
        xml.contains(&format!("property=\"tags\" typeHandler=\"{handler}\"/>")),
        "{xml}"
    );
    assert!(
        xml.contains(&format!("#{{tags,typeHandler={handler}}}")),
        "{xml}"
    );
    assert_eq!(xml.matches("id=\"page\"").count(), 1, "{xml}");
}

// ---------------------------------------------------------------- 从数据库生成

fn column(name: &str, data_type: &str) -> DatabaseColumn {
    DatabaseColumn {
        name: name.into(),
        data_type: data_type.into(),
        primary_key: name.eq_ignore_ascii_case("id"),
        ..Default::default()
    }
}

fn key(name: &str, data_type: &str) -> DatabaseColumn {
    DatabaseColumn {
        primary_key: true,
        ..column(name, data_type)
    }
}

fn table(dialect: Dialect, name: &str, columns: &[DatabaseColumn]) -> Table {
    Table {
        name: name.into(),
        schema: None,
        dialect,
        comment: None,
        columns: columns.to_vec(),
        key_type: KeyType::Guess,
    }
}

fn settings() -> GenSettings {
    GenSettings {
        table_prefix: "t_,sys_".into(),
        logic_delete: "deleted".into(),
        ..GenSettings::load()
    }
}

fn file(project: &Project, table: &Table, settings: &GenSettings, kind: &str) -> GeneratedFile {
    render_bundle(project, table, settings)
        .unwrap()
        .into_iter()
        .find(|file| file.kind == kind)
        .unwrap()
}

fn entity(table: &Table) -> String {
    let (_mock, project) = project();
    file(&project, table, &settings(), "entity").content
}

#[test]
fn a_column_is_named_only_when_mybatis_plus_would_guess_wrong() {
    let mysql = entity(&table(
        Dialect::MySql,
        "t_order",
        &[
            column("ID", "bigint"),
            column("order_no", "varchar(20)"),
            column("userName", "varchar(20)"),
            column("address_1", "varchar(20)"),
            column("plan_a_qty", "int"),
            column("desc", "varchar(20)"),
        ],
    ));
    for part in [
        "    @TableId(type = IdType.AUTO)\n    private Long id;",
        "    private Long id;\n\n    private String orderNo;",
        "    @TableField(\"userName\")\n    private String userName;",
        "    @TableField(\"address_1\")\n    private String address1;",
        "    private String address1;\n\n    private Integer planAQty;",
        "    @TableField(\"`desc`\")\n    private String desc;",
        "import com.baomidou.mybatisplus.annotation.TableField;\n",
    ] {
        assert!(mysql.contains(part), "{part} not in\n{mysql}");
    }
    // 大小写会被 PostgreSQL 改掉，要加引号；Oracle 的大写列名不用。
    let postgres = entity(&table(
        Dialect::Postgres,
        "order",
        &[column("userName", "text"), column("name", "text")],
    ));
    assert!(
        postgres.contains("@TableName(\"\\\"order\\\"\")"),
        "{postgres}"
    );
    assert!(
        postgres.contains("@TableField(\"\\\"userName\\\"\")"),
        "{postgres}"
    );
    let oracle = entity(&table(
        Dialect::Oracle,
        "T_ORDER",
        &[column("USER_NAME", "VARCHAR2"), column("LEVEL", "NUMBER")],
    ));
    assert!(
        oracle.contains("@TableName(\"T_ORDER\")\npublic class Order {"),
        "{oracle}"
    );
    assert_eq!(oracle.matches("@TableField").count(), 1, "{oracle}");
    assert!(
        oracle.contains("@TableField(\"\\\"LEVEL\\\"\")"),
        "{oracle}"
    );
}

#[test]
fn names_that_java_does_not_allow_are_changed() {
    let java = entity(&table(
        Dialect::MySql,
        "2024_order",
        &[
            column("class", "varchar(20)"),
            column("2fa_code", "varchar(6)"),
            column("Amount (USD)", "decimal(10,2)"),
            column("金额", "decimal(10,2)"),
            column("user_name", "varchar(20)"),
            column("userName", "varchar(20)"),
            column("URLPath", "varchar(20)"),
        ],
    ));
    for part in [
        "public class T2024Order {",
        "@TableField(\"class\")\n    private String class_;",
        "@TableField(\"`2fa_code`\")\n    private String _2faCode;",
        "@TableField(\"`Amount (USD)`\")\n    private BigDecimal amountUsd;",
        "private BigDecimal 金额;",
        "private String userName;",
        "@TableField(\"userName\")\n    private String userName2;",
        "@TableField(\"URLPath\")\n    private String urlPath;",
    ] {
        assert!(java.contains(part), "{part} not in\n{java}");
    }
}

#[test]
fn only_a_key_that_identifies_a_row_is_a_table_id() {
    let of = |dialect, columns: &[DatabaseColumn]| entity(&table(dialect, "user_role", columns));
    let text = of(Dialect::MySql, &[key("code", "varchar(32)")]);
    assert!(
        text.contains("    @TableId\n    private String code;"),
        "{text}"
    );
    assert!(!text.contains("IdType"), "{text}");
    let both = of(
        Dialect::MySql,
        &[key("user_id", "bigint"), key("role_id", "bigint")],
    );
    assert!(!both.contains("@TableId"), "{both}");
    assert!(both.contains("联合主键（user_id, role_id）"), "{both}");
    let sequence = DatabaseColumn {
        default_value: Some("nextval('log_seq'::regclass)".into()),
        ..key("log_no", "bigint")
    };
    let partitioned = of(Dialect::Postgres, &[key("day", "date"), sequence]);
    assert_eq!(partitioned.matches("@TableId").count(), 1);
    assert!(
        partitioned.contains("IdType.AUTO)\n    private Long logNo;"),
        "{partitioned}"
    );
    let filled = DatabaseColumn {
        default_value: Some("0".into()),
        ..key("no", "int")
    };
    assert!(!of(Dialect::MySql, &[filled]).contains("AUTO"));
    assert!(!of(Dialect::Oracle, &[key("ID", "NUMBER")]).contains("AUTO"));
    assert!(!of(Dialect::ClickHouse, &[key("id", "UInt32")]).contains("AUTO"));
}

/// 系统表里表示「由数据库生成」的那一项。
fn generated_flag(driver: &str) -> &'static str {
    match driver {
        "mysql" => "CASE WHEN EXTRA LIKE '%auto_increment%' THEN 1 ELSE 0 END",
        "postgres" => "CASE WHEN IS_IDENTITY = 'YES' THEN 1 ELSE 0 END",
        _ => {
            "COLUMNPROPERTY(OBJECT_ID(QUOTENAME(TABLE_SCHEMA) + '.' + QUOTENAME(TABLE_NAME)), COLUMN_NAME, 'IsIdentity')"
        }
    }
}

/// 读一张表并生成实体，返回 `@TableId` 那一行。`answer` 是系统表的回答，`files` 是项目里的文件，各一行。
fn table_id(
    mock: &MockHost,
    driver: &str,
    data_type: &str,
    answer: Option<Option<&str>>,
    files: &[(&str, &str)],
) -> String {
    // 搜索结果按 generation 缓存；测试宿主把它记在取项目的那一刻。
    mock.bump_project_generation("/p");
    let project = host::project_of("/p/x").unwrap();
    let source = ConnectedDataSource {
        source_id: "s".into(),
        name: "s".into(),
        driver: driver.into(),
        database: Some("shop".into()),
    };
    mock.set_connected_data_sources("/p", vec![source]);
    let at = DatabaseTableRef {
        source_id: "s".into(),
        catalog: None,
        schema: "shop".into(),
        table: "t_order".into(),
    };
    let info = DatabaseTableSchema {
        columns: vec![column("id", data_type), column("name", "text")],
        ..Default::default()
    };
    mock.set_database_table_schema("/p", &at, info);
    if let Some(value) = answer {
        let sql = format!(
            "SELECT {} FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = 'shop' AND TABLE_NAME = 't_order' AND COLUMN_NAME = 'id'",
            generated_flag(driver)
        );
        let result = openidea_plugin::DatabaseQueryResult {
            rows: vec![vec![value.map(str::to_owned)]],
            ..Default::default()
        };
        mock.set_database_query_result("/p", "s", &sql, result);
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.to_string()))
        .collect();
    mock.on_search(move |query, _| {
        let mut found = openidea_plugin::TextSearch::default();
        for (path, line) in &files {
            let included = query.include.iter().any(|glob| path.ends_with(&glob[1..]));
            if included && line.contains(&query.pattern) {
                found.matches.push(openidea_plugin::TextMatch {
                    location: openidea_plugin::Location {
                        path: path.clone(),
                        range: Default::default(),
                    },
                    line: line.clone(),
                });
            }
        }
        Ok(found)
    });
    let table = Table::read(&project, "s", "shop", "t_order").unwrap();
    let java = file(&project, &table, &settings(), "entity").content;
    let line = java.lines().find(|line| line.contains("@TableId")).unwrap();
    line.trim().to_owned()
}

const AUTO: &str = "@TableId(type = IdType.AUTO)";

/// 宿主不说主键是不是自增，猜错了 insert 就插不进去。
#[test]
fn the_database_says_whether_it_generates_the_key() {
    let (mock, _) = project();
    for driver in ["mysql", "postgres", "sqlServer"] {
        let of = |answer| table_id(&mock, driver, "bigint", Some(answer), &[]);
        assert_eq!(of(Some("1")), AUTO, "{driver}");
        assert_eq!(of(Some("0")), "@TableId", "{driver}");
        // 数据库说不清，等于没问到。
        assert_eq!(of(None), AUTO, "{driver}");
    }
    let no = Some(Some("0"));
    // 雪花 id 放不进 int，全局配置是自增时不写 `type` 就是自增。
    assert_eq!(
        table_id(&mock, "mysql", "int", no, &[]),
        "@TableId(type = IdType.INPUT)"
    );
    let auto = [("/p/a/application.yml", "      id-type: auto # 主键类型")];
    assert_eq!(
        table_id(&mock, "mysql", "bigint", no, &auto),
        "@TableId(type = IdType.ASSIGN_ID)"
    );
    // 文字主键不是数据库生成的，不用问。
    let text = table_id(&mock, "mysql", "varchar(32)", None, &[]);
    assert_eq!(text, "@TableId");
}

/// 没有 `database.query` 权限、查询失败时。
#[test]
fn a_key_follows_the_entities_and_the_configuration_of_the_project() {
    let (mock, _) = project();
    let of =
        |data_type: &str, files: &[(&str, &str)]| table_id(&mock, "mysql", data_type, None, files);
    let entities = |line: &'static str| [("/p/a/A.java", line), ("/p/a/B.java", line)];
    let assigned = entities("  @TableId(value = \"id\", type = IdType.ASSIGN_ID)");
    let plain = entities("    @TableId");
    let yml = |value: &'static str| [("/p/a/application-dev.yml", value)];
    assert_eq!(of("bigint", &assigned), "@TableId(type = IdType.ASSIGN_ID)");
    assert_eq!(of("bigint", &plain), "@TableId");
    assert_eq!(of("bigint", &yml("idType: ASSIGN_ID")), "@TableId");
    assert_eq!(of("bigint", &yml("id-type: AUTO")), "@TableId");
    // 超过一半才算习惯。
    let mixed = [assigned[0], plain[0], plain[1]];
    assert_eq!(of("bigint", &mixed), "@TableId");
    assert_eq!(of("bigint", &mixed[..2]), AUTO);
    // int 主键放不下雪花 id，只能是自增；项目里什么都没有时也按自增。
    assert_eq!(of("int", &assigned), AUTO);
    assert_eq!(of("bigint", &[]), AUTO);
    // 别的库也有叫这个名字的配置。
    let other = yml("easy-es.global-config.id-type: customize");
    assert_eq!(of("bigint", &other), AUTO);
}

#[test]
fn comments_cannot_end_the_javadoc() {
    let mut order = table(
        Dialect::MySql,
        "t_order",
        &[DatabaseColumn {
            comment: Some("如 src/**/*.java\n或 \\upload".into()),
            ..column("path", "varchar(20)")
        }],
    );
    order.comment = Some("订单 */ 表".into());
    let java = entity(&order);
    assert!(
        java.contains("/** 如 src/**&#47;*.java 或 &#92;upload */\n"),
        "{java}"
    );
    assert!(
        java.contains("/**\n * 订单 *&#47; 表\n *\n * 数据表 t_order 对应的实体。\n */"),
        "{java}"
    );
}

#[test]
fn an_entity_without_lombok_has_getters_and_setters() {
    let (_mock, project) = project();
    let order = table(
        Dialect::MySql,
        "t_order",
        &[
            column("id", "bigint"),
            column("is_paid", "tinyint(1)"),
            column("x_axis", "int"),
        ],
    );
    let plain = GenSettings {
        lombok: false,
        ..settings()
    };
    let java = file(&project, &order, &plain, "entity").content;
    for part in [
        "    public Long getId() {\n        return id;\n    }\n",
        "    public void setId(Long id) {\n        this.id = id;\n    }\n",
        "    public Boolean getIsPaid() {",
        "    public Integer getxAxis() {",
    ] {
        assert!(java.contains(part), "{part} not in\n{java}");
    }
    assert!(
        !java.contains("lombok") && !java.contains("import java.lang"),
        "{java}"
    );
    assert_eq!(parse_java(&java).unwrap().methods.len(), 6);
    assert!(!entity(&order).contains("getId"));
}

#[test]
fn a_table_named_like_an_annotation_still_compiles() {
    let (_mock, project) = project();
    let of = |name: &str, kind: &str| {
        let table = table(
            Dialect::MySql,
            name,
            &[column("id", "bigint"), column("name", "text")],
        );
        file(&project, &table, &settings(), kind).content
    };
    let data = of("data", "entity");
    assert!(
        data.contains("@lombok.Data\n") && !data.contains("import lombok"),
        "{data}"
    );
    assert!(of("string", "entity").contains("private java.lang.String name;"));
    assert!(
        of("long", "controller").contains("public Long getById(@PathVariable java.lang.Long id)")
    );
    let service = of("service", "serviceImpl");
    assert!(
        service
            .contains("@org.springframework.stereotype.Service\npublic class ServiceServiceImpl")
    );
    assert_eq!(service.matches(".Service;\n").count(), 1, "{service}");
    let mapper = of("mapper", "mapper");
    assert!(
        mapper.contains("@org.apache.ibatis.annotations.Mapper\npublic interface MapperMapper")
    );
    assert_eq!(mapper.matches(".Mapper;\n").count(), 1, "{mapper}");
    assert!(of("order", "serviceImpl").contains("import org.springframework.stereotype.Service;"));
}

#[test]
fn types_follow_the_database() {
    use Dialect::*;
    for (dialect, db, java) in [
        (Oracle, "DATE", "java.time.LocalDateTime"),
        (
            Oracle,
            "TIMESTAMP(6) WITH TIME ZONE",
            "java.time.OffsetDateTime",
        ),
        (
            Oracle,
            "TIMESTAMP(6) WITH LOCAL TIME ZONE",
            "java.time.LocalDateTime",
        ),
        (Oracle, "RAW", "byte[]"),
        (Oracle, "LONG", "java.lang.String"),
        (
            Postgres,
            "timestamp with time zone",
            "java.time.OffsetDateTime",
        ),
        (
            Postgres,
            "timestamp without time zone",
            "java.time.LocalDateTime",
        ),
        (Postgres, "time without time zone", "java.time.LocalTime"),
        (Postgres, "character varying", "java.lang.String"),
        (Postgres, "double precision", "java.lang.Double"),
        (Postgres, "bit varying", "java.lang.String"),
        (SqlServer, "timestamp", "byte[]"),
        (SqlServer, "bit", "java.lang.Boolean"),
        (SqlServer, "datetimeoffset", "java.time.OffsetDateTime"),
        (ClickHouse, "Nullable(Int64)", "java.lang.Long"),
        (
            ClickHouse,
            "LowCardinality(Nullable(String))",
            "java.lang.String",
        ),
        (ClickHouse, "Int8", "java.lang.Integer"),
        (ClickHouse, "UInt64", "java.math.BigInteger"),
        (
            ClickHouse,
            "DateTime64(3, 'UTC')",
            "java.time.LocalDateTime",
        ),
        (Sqlite, "INTEGER", "java.lang.Long"),
        // MySQL 原来就对的保持不变。
        (MySql, "tinyint(1)", "java.lang.Boolean"),
        (MySql, "tinyint(4)", "java.lang.Integer"),
        (MySql, "bit(1)", "java.lang.Boolean"),
        (MySql, "bit(8)", "java.lang.Long"),
        (MySql, "int(11)", "java.lang.Integer"),
        (MySql, "int(10) unsigned", "java.lang.Long"),
        (MySql, "bigint(20) unsigned", "java.lang.Long"),
        (MySql, "decimal(10,2)", "java.math.BigDecimal"),
        (MySql, "date", "java.time.LocalDate"),
        (MySql, "datetime(3)", "java.time.LocalDateTime"),
        (MySql, "timestamp", "java.time.LocalDateTime"),
        (MySql, "enum('a(1)','b')", "java.lang.String"),
        (MySql, "longblob", "byte[]"),
        (MySql, "json", "java.lang.String"),
        (Other, "BIT", "java.lang.Boolean"),
        (Other, "NUMBER(10,2)", "java.math.BigDecimal"),
    ] {
        assert_eq!(dialect.java_type(db), java, "{dialect:?} {db}");
    }
}

#[test]
fn the_xml_quotes_reserved_columns_and_lists_every_key_first() {
    let (_mock, project) = project();
    let order = table(
        Dialect::MySql,
        "user_role",
        &[
            column("desc", "varchar(20)"),
            key("user_id", "bigint"),
            key("role_id", "bigint"),
        ],
    );
    let xml = file(&project, &order, &settings(), "xml").content;
    assert!(xml.contains("        `desc`, user_id, role_id\n"), "{xml}");
    assert!(
        xml.contains("<id column=\"user_id\" property=\"userId\"/>\n        <id column=\"role_id\" property=\"roleId\"/>\n        <result column=\"desc\" property=\"desc\"/>"),
        "{xml}"
    );
}

#[test]
fn the_controller_finds_by_the_type_of_the_key() {
    let (_mock, project) = project();
    let of = |columns: &[DatabaseColumn]| {
        file(
            &project,
            &table(Dialect::MySql, "t_order", columns),
            &settings(),
            "controller",
        )
        .content
    };
    assert!(
        of(&[column("id", "bigint")]).contains("public Order getById(@PathVariable Long id) {")
    );
    assert!(of(&[key("code", "varchar(9)")]).contains("getById(@PathVariable String id)"));
    let none = of(&[key("a", "int"), key("b", "int")]);
    assert!(!none.contains("getById"), "{none}");
    assert!(
        none.ends_with("this.service = service;\n    }\n}\n"),
        "{none}"
    );
    assert_eq!(parse_java(&none).unwrap().name, "OrderController");
}

#[test]
fn a_saved_template_from_an_older_version_still_renders() {
    let (_mock, project) = project();
    let saved = "import {{basePackage}}.entity.{{entity}};\n@RequestMapping(\"/{{route}}\")\nclass {{class}}Api {\n  @GetMapping(\"/{id}\")\n  {{entity}} getById(@PathVariable Long id) { return null; } // {{unknown}}\n}\n";
    crate::codegen::templates::save("controller", saved).unwrap();
    let mut order = table(Dialect::MySql, "t_order", &[column("id", "bigint")]);
    order.comment = Some("{{table}}".into());
    let controller = file(&project, &order, &settings(), "controller").content;
    assert_eq!(
        controller,
        "import com.example.entity.Order;\n@RequestMapping(\"/order\")\nclass OrderApi {\n  @GetMapping(\"/{id}\")\n  Order getById(@PathVariable Long id) { return null; } // {{unknown}}\n}\n"
    );
    // 注释里的花括号不是变量。
    assert!(
        file(&project, &order, &settings(), "entity")
            .content
            .contains(" * {{table}}\n")
    );
    crate::codegen::templates::reset("controller").unwrap();
}

#[test]
fn the_table_knows_its_database_and_schema() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    let project = host::project_of("/p/x").unwrap();
    let read = |driver: &str, database: Option<&str>, schema: &str| {
        let source = ConnectedDataSource {
            source_id: "s".into(),
            name: "s".into(),
            driver: driver.into(),
            database: database.map(str::to_owned),
        };
        mock.set_connected_data_sources("/p", vec![source]);
        let at = DatabaseTableRef {
            source_id: "s".into(),
            catalog: None,
            schema: schema.into(),
            table: "t_order".into(),
        };
        let info = DatabaseTableSchema {
            columns: vec![column("id", "bigint")],
            ..Default::default()
        };
        mock.set_database_table_schema("/p", &at, info);
        Table::read(&project, "s", schema, "t_order").unwrap()
    };
    let sales = read("postgres", Some("app"), "sales");
    assert_eq!(sales.dialect, Dialect::Postgres);
    let java = file(&project, &sales, &settings(), "entity").content;
    assert!(
        java.contains("@TableName(value = \"t_order\", schema = \"sales\")"),
        "{java}"
    );
    for (driver, database, schema) in [
        ("postgres", Some("app"), "public"),
        ("sqlServer", Some("app"), "dbo"),
        ("mysql", Some("app"), "app"),
        ("mysql", None, "app"),
        ("oracle", None, "SALES"),
    ] {
        assert_eq!(read(driver, database, schema).schema, None, "{driver}");
    }
    assert_eq!(
        read("mysql", Some("app"), "logs").schema.as_deref(),
        Some("logs")
    );
}

#[test]
fn an_existing_xml_elsewhere_is_used_and_bad_paths_write_nothing() {
    let (mock, project) = project();
    let order = table(Dialect::MySql, "t_order", &[column("id", "bigint")]);
    let slashes = GenSettings {
        mapper_dir: "/src\\main\\resources\\sql/".into(),
        ..settings()
    };
    assert_eq!(
        file(&project, &order, &slashes, "xml").path,
        "src/main/resources/sql/OrderMapper.xml"
    );
    let outside = GenSettings {
        module_dir: "../other".into(),
        ..settings()
    };
    assert!(render_bundle(&project, &order, &outside).is_err());
    let elsewhere = "src/main/resources/mapper/order/OrderMapper.xml";
    // 搜索给的是绝对路径，页面上显示相对路径。宿主两种都认，这里只认登记过的写法。
    for path in [&format!("/p/{elsewhere}"), elsewhere] {
        mock.add_file(
            path,
            "<mapper namespace=\"com.example.mapper.OrderMapper\"></mapper>",
        );
    }
    let xml = file(&project, &order, &settings(), "xml");
    assert_eq!((xml.path.as_str(), xml.status), (elsewhere, "existing"));
}

// ---------------------------------------------------------------- 合并到已有实体

const USER_PATH: &str = "src/main/java/com/example/entity/User.java";
const USER: &str = "package com.example.entity;\n\nimport com.baomidou.mybatisplus.annotation.TableField;\n\n@TableName(\"t_user\")\npublic class User extends BaseEntity {\n    @TableField(\"user_name\")\n    private String name;\n    @TableField(exist = false)\n    private String extra;\n\n    public String getName() { return name; }\n}\n";

fn user_project(source: &str) -> (MockHost, Project) {
    let (mock, project) = project();
    mock.add_file(USER_PATH, source);
    mock.add_file(
        "/p/src/main/java/com/example/entity/BaseEntity.java",
        "package com.example.entity;\npublic class BaseEntity {\n  @TableId(type = IdType.ASSIGN_ID)\n  private Long id;\n  private LocalDateTime createTime;\n}",
    );
    (mock, project)
}

fn merged(source: &str, columns: &[DatabaseColumn]) -> GeneratedFile {
    let (_mock, project) = user_project(source);
    file(
        &project,
        &table(Dialect::MySql, "t_user", columns),
        &settings(),
        "entity",
    )
}

#[test]
fn columns_the_entity_already_maps_are_not_added_again() {
    let known = [
        column("ID", "bigint"),
        column("user_name", "varchar(20)"),
        column("create_time", "datetime"),
        column("extra", "varchar(20)"),
    ];
    assert_eq!(merged(USER, &known).status, "existing");
    // 属性名和列名对得上、但写明了属于另一列的，不算。
    let file = merged(USER, &[column("name", "varchar(20)")]);
    assert!(
        file.content
            .contains("@TableField(\"name\")\n    private String name2;"),
        "{}",
        file.content
    );
}

#[test]
fn a_merge_only_inserts() {
    let balance = [column("balance", "decimal(10,2)")];
    let expected = USER
        .replace("TableField;\n", "TableField;\nimport java.math.BigDecimal;\n")
        .replace(
            "return name; }\n",
            "return name; }\n\n    private BigDecimal balance;\n\n    public BigDecimal getBalance() {\n        return balance;\n    }\n\n    public void setBalance(BigDecimal balance) {\n        this.balance = balance;\n    }\n",
        );
    let file = merged(USER, &balance);
    assert_eq!(
        (file.status, file.content.as_str()),
        ("merge", expected.as_str())
    );
    // CRLF 文件里插入的也是 CRLF。
    let crlf = merged(&USER.replace('\n', "\r\n"), &balance);
    assert_eq!(crlf.content, expected.replace('\n', "\r\n"));
    // 版权声明里的分号不是 import 的位置。
    let license = "/*\n * Licensed under X;\n * all rights reserved.\n */\n";
    let file = merged(&format!("{license}{USER}"), &balance);
    assert_eq!(file.content, format!("{license}{expected}"));
    let bare = "/* a; */\n@Data\npublic class User {}\n";
    assert_eq!(
        merged(bare, &balance).content,
        "import java.math.BigDecimal;\n\n/* a; */\n@Data\npublic class User {\n    private BigDecimal balance;\n}\n"
    );
    let tabs = "@Data\npublic class User {\n\tprivate Long id;\n}\n";
    assert!(
        merged(tabs, &[column("age", "int")])
            .content
            .ends_with("id;\n\n\tprivate Integer age;\n}\n")
    );
}

#[test]
fn the_entity_of_another_table_is_not_touched() {
    let (_mock, project) = user_project(USER);
    let other = table(Dialect::MySql, "sys_user", &[column("dept_id", "bigint")]);
    let error = render_bundle(&project, &other, &settings())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("t_user") && error.contains("sys_user"),
        "{error}"
    );
    assert_eq!(project.read_file(USER_PATH).unwrap(), USER);
    // 引号和 schema 不影响比较。
    let own = USER.replace("\"t_user\"", "value = \"`T_USER`\", schema = \"app\"");
    assert_eq!(merged(&own, &[column("id", "bigint")]).status, "existing");
}

// ---------------------------------------------------------------- 沿用项目里已有的包和类

/// 模块 `dir` 的设置，基础包 `base`，实体放在 `domain`。
fn module(dir: &str, base: &str) -> GenSettings {
    GenSettings {
        module_dir: dir.into(),
        base_package: base.into(),
        entity_package: "domain".into(),
        ..settings()
    }
}

#[test]
fn the_entity_goes_into_the_package_the_project_uses() {
    let (_mock, project) = project();
    let order = table(Dialect::MySql, "t_order", &[column("id", "bigint")]);
    let shop = module("", "com.x.shop");
    let file = |kind: &str| file(&project, &order, &shop, kind);
    let entity = file("entity");
    assert_eq!(entity.path, "src/main/java/com/x/shop/domain/Order.java");
    assert!(entity.content.starts_with("package com.x.shop.domain;\n"));
    let import = "import com.x.shop.domain.Order;\n";
    for kind in ["mapper", "service", "serviceImpl", "controller"] {
        let text = file(kind).content;
        assert!(text.contains(import), "{kind}: {text}");
    }
    assert!(
        file("xml")
            .content
            .contains("type=\"com.x.shop.domain.Order\"")
    );
    // 以前保存过的模板里写的是 `entity`，也跟着走。
    let old = "package {{basePackage}}.{{mapperPackage}};\nimport {{basePackage}}.entity.{{entity}};\ninterface {{class}}Mapper {}\n";
    templates::save("mapper", old).unwrap();
    templates::save(
        "entity",
        "package {{basePackage}}.entity;\nclass {{class}} {}\n",
    )
    .unwrap();
    assert!(file("mapper").content.contains(import));
    assert!(
        file("entity")
            .content
            .starts_with("package com.x.shop.domain;\n")
    );
}

#[test]
fn classes_the_module_already_has_are_used_where_they_are() {
    let (mock, project) = project();
    let dept = "common/src/main/java/com/x/common/domain/entity/Dept.java";
    let controller = "system/src/main/java/com/x/system/controller/admin/DeptController.java";
    let mapper = "system/src/main/java/com/x/system/mapper/DeptMapper.java";
    for (path, text) in [
        (
            dept,
            "package com.x.common.domain.entity;\n@Data\npublic class Dept {\n    private Long id;\n    private String title;\n}\n",
        ),
        // 不用 MyBatis-Plus 的项目：从 import 看出实体。
        (
            mapper,
            "package com.x.system.mapper;\nimport com.x.common.domain.entity.Dept;\npublic interface DeptMapper {\n    Dept one(Long id);\n}\n",
        ),
        (
            controller,
            "package com.x.system.controller.admin;\npublic class DeptController {}\n",
        ),
        // 别的模块和测试代码里的不算。
        (
            "other/src/main/java/com/x/other/service/DeptService.java",
            "package com.x.other.service;\npublic class DeptService {}\n",
        ),
        (
            "system/src/test/java/com/x/system/DeptServiceImpl.java",
            "package com.x.system;\nclass DeptServiceImpl {}\n",
        ),
    ] {
        mock.add_file(path, text);
    }
    let columns = [
        column("id", "bigint"),
        column("title", "varchar(20)"),
        column("leader", "varchar(20)"),
    ];
    let table = table(Dialect::MySql, "sys_dept", &columns);
    let files = render_bundle(&project, &table, &module("system", "com.x.system")).unwrap();
    let by_kind = |kind: &str| files.iter().find(|file| file.kind == kind).unwrap();
    let at = |kind: &str| (by_kind(kind).path.as_str(), by_kind(kind).status);
    assert_eq!(at("entity"), (dept, "merge"));
    assert!(by_kind("entity").content.contains("private String leader;"));
    assert_eq!(at("mapper"), (mapper, "existing"));
    assert!(by_kind("mapper").content.contains("Dept one(Long id);"));
    assert_eq!(at("controller"), (controller, "existing"));
    let new = "system/src/main/java/com/x/system/service/DeptService.java";
    assert_eq!(at("service"), (new, "new"));
    let service = &by_kind("serviceImpl").content;
    for import in [
        "import com.x.common.domain.entity.Dept;\n",
        "import com.x.system.mapper.DeptMapper;\n",
        "import com.x.system.service.DeptService;\n",
    ] {
        assert!(service.contains(import), "{service}");
    }
    let xml = &by_kind("xml").content;
    assert!(
        xml.contains("type=\"com.x.common.domain.entity.Dept\""),
        "{xml}"
    );
    mock.open_editor(
        &format!("/p/{dept}"),
        "java",
        &project.read_file(dept).unwrap(),
        &[(0, 0, 0, 0)],
    );
    apply_bundle(&project, &files, true).unwrap();
    assert!(mock.editor_text().contains("leader"));
    assert!(
        !project
            .exists("system/src/main/java/com/x/system/domain/Dept.java")
            .unwrap()
    );
}

#[test]
fn an_entity_is_recognized_by_its_table_not_only_by_its_name() {
    let (mock, project) = project();
    let customer = "src/main/java/com/x/crm/po/Customer.java";
    mock.add_file(
        customer,
        "package com.x.crm.po;\n@Data\n@TableName(\"t_customer\")\npublic class Customer {\n    private Long id;\n}\n",
    );
    mock.add_file(
        "src/main/java/com/x/crm/dto/Order.java",
        "package com.x.crm.dto;\npublic class Order {}\n",
    );
    let shop = module("", "com.x.shop");
    let id = [column("id", "bigint")];
    let found = file(
        &project,
        &table(Dialect::MySql, "t_customer", &id),
        &shop,
        "entity",
    );
    assert_eq!((found.path.as_str(), found.status), (customer, "existing"));
    // 同名的 DTO 不是这张表的实体。
    let order = table(Dialect::MySql, "t_order", &id);
    let new = file(&project, &order, &shop, "entity");
    assert_eq!(
        (new.path.as_str(), new.status),
        ("src/main/java/com/x/shop/domain/Order.java", "new")
    );
    // Mapper 用的实体可以叫别的名字。
    mock.add_file(
        "src/main/java/com/x/crm/po/OrderDO.java",
        "package com.x.crm.po;\n@TableName(\"t_order\")\npublic class OrderDO {\n    private Long id;\n}\n",
    );
    mock.add_file(
        "src/main/java/com/x/crm/dao/OrderMapper.java",
        "package com.x.crm.dao;\nimport com.x.crm.po.OrderDO;\npublic interface OrderMapper extends BaseMapper<OrderDO> {}\n",
    );
    let service = file(&project, &order, &shop, "serviceImpl").content;
    for part in [
        "import com.x.crm.po.OrderDO;\n",
        "import com.x.crm.dao.OrderMapper;\n",
        "class OrderServiceImpl extends ServiceImpl<OrderMapper, OrderDO> implements OrderService",
    ] {
        assert!(service.contains(part), "{service}");
    }
    let controller = file(&project, &order, &shop, "controller").content;
    assert!(
        controller.contains("public OrderDO getById("),
        "{controller}"
    );
    // 同名的 Mapper 属于另一张表时，生成出来的编译不了，什么都不写。
    let other = table(Dialect::MySql, "sys_order", &id);
    let error = render_bundle(&project, &other, &shop)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("t_order") && error.contains("sys_order"),
        "{error}"
    );
}

#[test]
fn a_new_entity_joins_the_module_that_holds_the_entities() {
    let (mock, project) = project();
    let holds = |module: &str| {
        mock.add_file(
            &format!("/p/{module}src/main/java/com/x/admin/api/entity/User.java"),
            "package com.x.admin.api.entity;\npublic class User {}\n",
        );
    };
    let biz = GenSettings {
        entity_package: "api.entity".into(),
        ..module("biz", "com.x.admin")
    };
    let order = table(Dialect::MySql, "t_order", &[column("id", "bigint")]);
    let path = |kind: &str| file(&project, &order, &biz, kind).path;
    let class = "src/main/java/com/x/admin/api/entity/Order.java";
    // 哪里都没有这个包：和 Mapper 一起。
    assert_eq!(path("entity"), format!("biz/{class}"));
    holds("api/");
    assert_eq!(path("entity"), format!("api/{class}"));
    assert_eq!(
        path("mapper"),
        "biz/src/main/java/com/x/admin/mapper/OrderMapper.java"
    );
    // 分不清是哪个模块，或者自己的模块里就有。
    holds("other/");
    assert_eq!(path("entity"), format!("biz/{class}"));
}

#[test]
fn the_xml_uses_the_properties_of_an_existing_entity() {
    let (_mock, project) = user_project(USER);
    let columns = [
        column("id", "bigint"),
        column("user_name", "varchar(20)"),
        column("extra", "varchar(20)"),
        column("age", "int"),
    ];
    let user = table(Dialect::MySql, "t_user", &columns);
    let xml = file(&project, &user, &settings(), "xml").content;
    // 没有 userName 这个属性，写进 resultMap 启动就会报错。
    assert!(xml.contains("<id column=\"id\" property=\"id\"/>"), "{xml}");
    assert!(
        xml.contains("<result column=\"user_name\" property=\"name\"/>"),
        "{xml}"
    );
    assert!(
        xml.contains("<result column=\"age\" property=\"age\"/>"),
        "{xml}"
    );
    assert!(!xml.contains("property=\"extra\""), "{xml}");
}

#[test]
fn a_merge_into_an_open_entity_can_be_undone() {
    let (mock, project) = user_project(USER);
    mock.open_editor(&format!("/p/{USER_PATH}"), "java", USER, &[(0, 0, 0, 0)]);
    let user = table(Dialect::MySql, "t_user", &[column("age", "int")]);
    let files = render_bundle(&project, &user, &settings()).unwrap();
    let results = apply_bundle(&project, &files, true).unwrap();
    assert_eq!(results[0]["action"], "merged");
    assert!(mock.editor_text().contains("private Integer age;"));
    assert_eq!(mock.editor_text(), files[0].content);
}

// ---------------------------------------------------------------- 命令

#[test]
fn generate_code_asks_for_the_schema_once() {
    let (mock, project) = project();
    mock.set_connected_data_sources(
        "/p",
        vec![ConnectedDataSource {
            source_id: "s".into(),
            name: "s".into(),
            driver: "mysql".into(),
            database: Some("one".into()),
        }],
    );
    mock.set_database_schemas("/p", "s", vec!["one".into(), "two".into()]);
    let summary = DatabaseTableSummary {
        name: "orders".into(),
        ..Default::default()
    };
    mock.set_database_tables("/p", "s", "one", vec![summary]);
    let at = DatabaseTableRef {
        source_id: "s".into(),
        catalog: None,
        schema: "one".into(),
        table: "orders".into(),
    };
    let info = DatabaseTableSchema {
        columns: vec![column("id", "bigint")],
        ..Default::default()
    };
    mock.set_database_table_schema("/p", &at, info);
    mock.answer_next_prompt(Some(&["one"]));
    mock.answer_next_prompt(Some(&["orders"]));
    crate::generate_code(&mock.invocation(), None).unwrap();
    assert!(
        project
            .exists("src/main/java/com/example/entity/Orders.java")
            .unwrap()
    );
}

#[test]
fn a_mapper_xml_is_only_made_for_a_mapper() {
    let (mock, project) = project();
    mock.open_editor(
        "/p/src/main/java/a/service/OrderService.java",
        "java",
        "package a.service;\npublic class OrderService {\n}",
        &[(0, 0, 0, 0)],
    );
    assert!(crate::generate_xml(&mock.invocation()).is_err());
    assert!(
        !project
            .exists("/p/src/main/resources/mapper/OrderService.xml")
            .unwrap()
    );
}

/// 逻辑删除自带一个条件，不能让没写条件的删除因此变成「删掉全部」。
#[test]
fn a_logical_delete_still_needs_a_condition() {
    let host = MockHost::install();
    host.set_project_root(Some("/p"));
    let project = openidea_plugin::host::project_of("/p/x").unwrap();
    host.add_file(
        "/p/src/main/java/a/entity/Order.java",
        "package a.entity;\npublic class Order {\n  @TableId\n  private Long id;\n  private Integer status;\n  @TableLogic\n  private Integer deleted;\n}",
    );
    let mapping =
        crate::codegen::method_name::mapping::entity_mapping(&project, "a.entity.Order").unwrap();
    for name in ["delete", "deleteAll", "deleteBy", "updateStatus"] {
        assert!(generate(name, &mapping).is_none(), "{name}");
    }
    let xml = generate("deleteById", &mapping).unwrap().xml;
    assert!(xml.contains("update") && xml.contains("id = #{id"), "{xml}");
}
