use crate::sql::dialect::SqlDialect;
use crate::sql::params::{
    SqlParamSpec, SqlParamType, collect_statement_params, collect_test_names_with_locals,
    form_parameters,
};
use crate::sql::preview::render_with_mapper;
use crate::sql::readonly::ensure_readonly_query;
use crate::sql::run::prepare;
use crate::syntax::xml::parse_mapper;
use openidea_plugin::mock::MockHost;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// 语句放进 `<select id="q">` 后，表单要问的参数。
fn asked(body: &str) -> Vec<String> {
    let source = format!("<mapper namespace=\"a.M\"><select id=\"q\">{body}</select></mapper>");
    let mapper = parse_mapper(&source).unwrap();
    collect_statement_params(&source, &mapper, mapper.statement("q").unwrap())
        .into_iter()
        .map(|param| param.name)
        .collect()
}

#[test]
fn parameter_types_come_from_the_mapper_method() {
    let mock = MockHost::install();
    mock.add_file("/project/a/Req.java", "package a;\npublic class Req {\n  private String name;\n  private Integer orgId;\n  private Boolean isPublic;\n  private List<Integer> viewAc;\n}");
    mock.add_file("/project/a/BoardMapper.java", "package a;\npublic interface BoardMapper {\n  List<B> page(@Param(\"req\") Req req, @Param(\"userId\") Long userId);\n  B one(Long key);\n}");
    mock.add_file(
        "/project/src/main/resources/application-dev.yml",
        "spring:\n  datasource:\n    url: jdbc:mysql://127.0.0.1:3306/app\n",
    );
    mock.add_file("/project/B.xml", "<mapper namespace=\"a.BoardMapper\">\n<select id=\"page\">select 1 where u = #{userId}\n<if test=\"req.name != null\">and n = #{req.name}</if>\n<if test=\"req.isPublic != null\">and p = #{req.isPublic}</if> and o = #{req.orgId}\n<foreach collection=\"req.viewAc\" item=\"i\">#{i}</foreach></select>\n<select id=\"one\">select 1 where id = #{id}</select></mapper>");
    let ctx = mock.invocation();
    let page = prepare(&ctx, "/project/B.xml", "page").unwrap();
    assert_eq!(
        page.types(),
        [
            ("req.isPublic", "boolean"),
            ("req.name", "string"),
            ("req.orgId", "number"),
            ("req.viewAc", "array"),
            ("userId", "number"),
        ]
    );
    let one = prepare(&ctx, "/project/B.xml", "one").unwrap();
    assert_eq!(one.types(), [("id", "number")]);
    // 留空一律是 NULL，不管选了什么类型。
    let blank = |kind: &str| json!({"id": {"type": kind, "value": " "}});
    for kind in ["string", "number", "array"] {
        assert_eq!(
            form_parameters(&one.params, &blank(kind)).unwrap(),
            json!({"id": null})
        );
    }
}

#[test]
fn collects_foreach_collection_as_array_and_excludes_loop_locals() {
    let xml = r#"<mapper namespace="demo.M">
            <sql id="idFilter">
                <if test="ids != null and ids.size() &gt; 0">
                    AND id IN
                    <foreach collection="ids" item="id" index="idx" open="(" separator="," close=")">
                        #{id}
                    </foreach>
                </if>
            </sql>
            <select id="findUsers">
                SELECT * FROM users
                <where>
                    <include refid="idFilter"/>
                    <if test="status != null and status != 'deleted'">
                        AND status = #{status}
                    </if>
                    <foreach collection="groups" item="group">
                        <foreach collection="group.tags" item="tag">
                            AND tag = #{tag}
                        </foreach>
                    </foreach>
                </where>
            </select>
        </mapper>"#;
    let mapper = parse_mapper(xml).unwrap();
    let statement = mapper.statement("findUsers").unwrap();
    let params = collect_statement_params(xml, &mapper, statement);
    assert_eq!(
        params,
        vec![
            SqlParamSpec {
                name: "groups".into(),
                default_type: SqlParamType::Array,
            },
            SqlParamSpec {
                name: "ids".into(),
                default_type: SqlParamType::Array,
            },
            SqlParamSpec {
                name: "status".into(),
                default_type: SqlParamType::String,
            },
        ]
    );
}

#[test]
fn renders_foreach_query_from_array_form_parameter() {
    let xml = r#"<mapper namespace="demo.M">
            <select id="findByIds">
                SELECT * FROM users WHERE id IN
                <foreach collection="ids" item="id" open="(" separator="," close=")">
                    #{id}
                </foreach>
            </select>
        </mapper>"#;
    let mapper = parse_mapper(xml).unwrap();
    let statement = mapper.statement("findByIds").unwrap();
    let specs = collect_statement_params(xml, &mapper, statement);
    let fields = json!({
        "ids": { "type": "array", "value": "[1, 2, 3]" }
    });
    let params = form_parameters(&specs, &fields).unwrap();
    let sql = render_with_mapper(xml, &mapper, statement, &params).unwrap();
    assert_eq!(
        sql,
        "SELECT * FROM users WHERE id IN\n                (\n                    1\n                ,\n                    2\n                ,\n                    3\n                )"
    );
    assert!(ensure_readonly_query(&sql, SqlDialect::Standard).is_ok());
}

#[test]
fn rejects_invalid_array_and_number_form_values() {
    let array_specs = vec![SqlParamSpec {
        name: "ids".into(),
        default_type: SqlParamType::Array,
    }];
    assert!(
        form_parameters(
            &array_specs,
            &json!({"ids": {"type": "array", "value": "123"}})
        )
        .is_err()
    );
    assert!(
        form_parameters(
            &array_specs,
            &json!({"ids": {"type": "array", "value": "[1,"}})
        )
        .is_err()
    );

    let num_specs = vec![SqlParamSpec {
        name: "age".into(),
        default_type: SqlParamType::String,
    }];
    assert!(
        form_parameters(
            &num_specs,
            &json!({"age": {"type": "number", "value": "\"not-a-number\""}})
        )
        .is_err()
    );
}

#[test]
fn accepts_empty_parameter_list_without_fields() {
    assert_eq!(form_parameters(&[], &Value::Null).unwrap(), json!({}));
    assert_eq!(form_parameters(&[], &json!({})).unwrap(), json!({}));
}

#[test]
fn keeps_dotted_test_parameter_as_one_path() {
    let mut params = BTreeMap::new();
    collect_test_names_with_locals("user.name != null", &BTreeSet::new(), &mut params);
    assert_eq!(
        params.keys().cloned().collect::<Vec<_>>(),
        vec!["user.name"]
    );
}

#[test]
fn an_object_with_a_null_check_is_asked_for_by_its_fields() {
    let body = "select 1<if test=\"req != null and req.name != null\"> where n = #{req.name}</if>";
    assert_eq!(asked(body), ["req.name"]);
    let source = format!("<mapper namespace=\"a.M\"><select id=\"q\">{body}</select></mapper>");
    let mapper = parse_mapper(&source).unwrap();
    let statement = mapper.statement("q").unwrap();
    let specs = collect_statement_params(&source, &mapper, statement);
    let render = |value: &str| {
        let fields = json!({"req.name": {"type": "string", "value": value}});
        let params = form_parameters(&specs, &fields).unwrap();
        render_with_mapper(&source, &mapper, statement, &params).unwrap()
    };
    assert_eq!(render("bob"), "select 1 where n = 'bob'");
    assert_eq!(render(""), "select 1");
    assert_eq!(asked("<if test=\"req != null\">#{id}</if>"), ["id", "req"]);
    assert_eq!(
        asked(
            "<if test=\"ids != null and ids.size > 0\"><foreach collection=\"ids\" item=\"i\">#{i}</foreach></if>"
        ),
        ["ids"]
    );
}

#[test]
fn a_bind_is_asked_for_by_the_parameters_in_its_value() {
    assert_eq!(
        asked("<bind name=\"pattern\" value=\"'%' + req.name + '%'\"/>where a like #{pattern}"),
        ["req.name"]
    );
    // 和参数同名：要问的就是它。
    assert_eq!(
        asked("<bind name=\"name\" value=\"'%' + name + '%'\"/>where a like #{name}"),
        ["name"]
    );
    // 后面的 bind 和子标签里都能用前面的；写在前面的还是外面的参数。
    assert_eq!(
        asked(
            "#{b} <bind name=\"a\" value=\"x\"/><bind name=\"b\" value=\"a + y\"/><if test=\"b != null\">#{a} #{b}</if>"
        ),
        ["b", "x", "y"]
    );
    // 在子标签里定义的，对后面也有效。
    assert_eq!(
        asked("<if test=\"n != null\"><bind name=\"p\" value=\"n\"/></if>#{p}"),
        ["n"]
    );
}

#[test]
fn numbers_that_cannot_be_passed_exactly_are_refused() {
    let specs = |kind| {
        [SqlParamSpec {
            name: "n".into(),
            default_type: kind,
        }]
    };
    let number = |value: &str| {
        form_parameters(
            &specs(SqlParamType::Number),
            &json!({"n": {"type": "number", "value": value}}),
        )
    };
    for exact in [
        "0",
        "-0.0",
        "7",
        "-1.50",
        "1e3",
        "0.000001",
        "18446744073709551615",
        "1234567890.12345",
    ] {
        assert!(number(exact).is_ok(), "{exact}");
    }
    for lossy in ["1234567890.123456789", "123456789012345678901234567890"] {
        let error = number(lossy).unwrap_err().to_string();
        assert!(error.contains(lossy), "{error}");
    }
    let array = |value: &str| {
        form_parameters(
            &specs(SqlParamType::Array),
            &json!({"n": {"type": "array", "value": value}}),
        )
    };
    assert!(array("[1, 2.5, -3e2]").is_ok());
    assert!(array(r#"["1234567890.123456789", "a\"1234567890.123456789", 1]"#).is_ok());
    assert!(array("[1, 1234567890.123456789]").is_err());
}
