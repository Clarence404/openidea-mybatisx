use crate::sql::preview::{render_with_mapper, sketch};
use crate::syntax::xml::parse_mapper;
use serde_json::Value;
use serde_json::json;

fn shown(test: &str, params: Value) -> Result<bool, String> {
    let source = format!(
        "<mapper namespace=\"a.M\"><select id=\"q\">select 1<if test=\"{test}\"> yes</if></select></mapper>"
    );
    let mapper = parse_mapper(&source).unwrap();
    render_with_mapper(&source, &mapper, mapper.statement("q").unwrap(), &params)
        .map(|sql| sql.contains("yes"))
        .map_err(|error| error.to_string())
}

#[test]
fn a_sketch_needs_no_parameters() {
    let xml = r##"<mapper namespace="a.M"><select id="x">select * from t
<where>
<if test="a != null">and a = #{a,jdbcType=VARCHAR}</if>
<if test="ids.size() > 0">and id in <foreach collection="ids" item="i" open="(" separator="," close=")">#{i}</foreach></if>
</where></select></mapper>"##;
    let mapper = parse_mapper(xml).unwrap();
    let sql = sketch(xml, &mapper, &mapper.statements[0]).unwrap();
    let flat = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        flat.to_lowercase(),
        "select * from t where a = #{a,jdbctype=varchar} and id in (#{i})"
    );
}

#[test]
fn test_expressions_keep_every_operator() {
    for (test, params, expected) in [
        ("!flag", json!({"flag": true}), false),
        ("!flag", json!({"flag": false}), true),
        ("!(a == 1)", json!({"a": 2}), true),
        ("s == -1", json!({"s": 1}), false),
        ("s == -1", json!({"s": -1}), true),
        ("age &gt;= 18", json!({"age": 18}), true),
        ("age &lt; 18", json!({"age": 18}), false),
        ("a == 1 &amp;&amp; b == 2", json!({"a": 1, "b": 2}), true),
        ("a == 1 || b == 2", json!({"a": 3, "b": 2}), true),
        ("name != null and name != ''", json!({"name": "x"}), true),
    ] {
        assert_eq!(shown(test, params.clone()), Ok(expected), "{test} {params}");
    }
}

#[test]
fn a_null_guard_stops_the_rest_of_the_test() {
    let guard = "ids != null and ids.size() > 0";
    assert_eq!(shown(guard, json!({"ids": null})), Ok(false));
    assert_eq!(shown(guard, json!({"ids": []})), Ok(false));
    assert_eq!(shown(guard, json!({"ids": [1]})), Ok(true));
    assert_eq!(
        shown("ids == null or ids.size() == 0", json!({"ids": null})),
        Ok(true)
    );
    assert_eq!(
        shown(
            "(u != null and u.a > -u.b) or c",
            json!({"u": null, "c": true})
        ),
        Ok(true)
    );
}

#[test]
fn an_unknown_symbol_is_an_error_not_a_guess() {
    for test in ["a % 2 == 0", "a[0] == 1", "@a.B@c(a)", "a in {1, 2}"] {
        assert!(shown(test, json!({"a": 1})).is_err(), "{test}");
    }
}
