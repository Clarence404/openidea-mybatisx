use crate::panel::codegen::codegen_options;
use openidea_plugin::mock::MockHost;

#[test]
fn codegen_lists_connected_sources_first_and_marks_the_rest() {
    let mock = MockHost::install();
    let root = mock.invocation().project().unwrap().root().unwrap();
    mock.add_file(
        ".openidea/data-sources.toml",
        "[[data-source]]\nid = \"a\"\nname = \"MyBatisX / a\"\ndriver = \"postgres\"\n[[data-source]]\nid = \"b\"\nname = \"b\"\ndriver = \"mysql\"\n",
    );
    mock.set_connected_data_sources(
        &root,
        vec![openidea_plugin::ConnectedDataSource {
            source_id: "b".into(),
            name: "b".into(),
            driver: "mysql".into(),
            database: None,
        }],
    );
    let options = codegen_options(&mock.invocation()).unwrap();
    let seen: Vec<_> = options["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["sourceId"].as_str().unwrap(),
                s["connected"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(seen, [("b", true), ("a", false)]);
}
