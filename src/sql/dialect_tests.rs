use crate::sql::dialect::{SqlDialect, quote_string};

#[test]
fn postgres_strings_are_escaped_only_when_needed() {
    let quote = |value: &str| quote_string(value, SqlDialect::Postgres);
    assert_eq!(quote("1"), "'1'");
    assert_eq!(quote("it's"), "'it''s'");
    assert_eq!(quote(r"a\' or 1=1"), r"E'a\\'' or 1=1'");
}
