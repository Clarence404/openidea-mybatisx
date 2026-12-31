use crate::config::formats::parse_properties;
use crate::config::formats::parse_toml;
use crate::config::formats::parse_yaml_documents;

#[test]
fn parses_spring_properties() {
    let values = parse_properties(
        "spring.datasource.url=jdbc:mysql://127.0.0.1:3306/app\nspring.datasource.username=dev",
    );
    assert_eq!(values["spring.datasource.username"], "dev");
}

#[test]
fn parses_nested_yaml() {
    let documents = parse_yaml_documents(
        "spring:\n  datasource:\n    url: jdbc:postgresql://localhost:5432/app",
    );
    let values = &documents[0];
    assert_eq!(
        values["spring.datasource.url"],
        "jdbc:postgresql://localhost:5432/app"
    );
}

#[test]
fn parses_toml_comments_and_profile_arrays() {
    let values = parse_toml(
        "[spring.datasource]\nurl = \"jdbc:mysql://localhost:3306/app\" # comment\nusername = \"dev\"\n[spring.profiles]\nactive = [\"dev\", \"local\"]\n",
    );
    assert_eq!(
        values["spring.datasource.url"],
        "jdbc:mysql://localhost:3306/app"
    );
    assert_eq!(values["spring.profiles.active"], "dev,local");
}

#[test]
fn properties_are_unescaped_like_java_does() {
    let values = parse_properties(
        "a=x\\\\y\\u0021\nb = 1\\\n   2\\\\\nc\\:d=\"q\"\n  ! note\ne=C:\\\\tmp\nf=\\u12\n空 = 值\n",
    );
    let expected = [
        ("a", "x\\y!"),
        ("b", "12\\"),
        ("c:d", "\"q\""),
        ("e", "C:\\tmp"),
        ("f", "\\u12"),
        ("空", "值"),
    ];
    for (key, value) in expected {
        assert_eq!(values[key], value, "{key}");
    }
    assert_eq!(values.len(), expected.len());
}
