use crate::codegen::bundle::{generate_from_table, render_bundle};
use crate::codegen::settings::GenSettings;
use crate::codegen::table::{KeyType, Table};
use crate::syntax::dialect::Dialect;
use openidea_plugin::DatabaseColumn;
use openidea_plugin::mock::MockHost;

fn table(name: &str, columns: &[DatabaseColumn]) -> Table {
    Table {
        name: name.into(),
        schema: None,
        dialect: Dialect::Postgres,
        comment: None,
        columns: columns.to_vec(),
        key_type: KeyType::Guess,
    }
}

#[test]
fn generates_files_without_overwriting_existing_sources() {
    let mock = MockHost::install();
    let project = mock.invocation().project().unwrap();
    let settings = GenSettings::load();
    let table = table(
        "demo",
        &[DatabaseColumn {
            name: "id".into(),
            data_type: "BIGINT".into(),
            primary_key: true,
            ..Default::default()
        }],
    );
    let paths = generate_from_table(&project, &table, &settings).unwrap();
    assert_eq!(paths.len(), 6);
    assert!(paths.iter().all(|path| project.exists(path).unwrap()));
    assert!(generate_from_table(&project, &table, &settings).is_err());
}

#[test]
fn table_code_compiles_on_its_own_and_lands_in_the_module() {
    let mock = MockHost::install();
    let project = mock.invocation().project().unwrap();
    let settings = GenSettings {
        module_dir: "order/order-service/".into(),
        table_prefix: "t_".into(),
        ..GenSettings::load()
    };
    let column = |name: &str, ty: &str| DatabaseColumn {
        name: name.into(),
        data_type: ty.into(),
        primary_key: name == "id",
        ..Default::default()
    };
    let columns = [
        column("id", "int8"),
        column("amount", "numeric(10,2)"),
        column("created_at", "timestamp(6) without time zone"),
        column("due", "date"),
        column("paid", "tinyint(1)"),
        column("lasts", "interval"),
    ];
    let files = render_bundle(&project, &table("t_order", &columns), &settings).unwrap();
    let file = |kind: &str| files.iter().find(|f| f.kind == kind).unwrap();
    let entity = &file("entity").content;
    for part in [
        "import java.math.BigDecimal;",
        "import java.time.LocalDate;",
        "import java.time.LocalDateTime;",
        "private Long id;",
        "private LocalDate due;",
        "private Boolean paid;",
        "private String lasts;",
    ] {
        assert!(entity.contains(part), "{part} not in\n{entity}");
    }
    assert_eq!(
        file("xml").path,
        "order/order-service/src/main/resources/mapper/OrderMapper.xml"
    );
    assert!(
        file("xml")
            .content
            .contains("<id column=\"id\" property=\"id\"/>")
    );
    assert!(file("xml").content.contains("id, amount, created_at"));
    assert!(
        files
            .iter()
            .all(|f| f.path.starts_with("order/order-service/src/main/"))
    );
}
