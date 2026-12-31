use crate::features::actions::xml_gutter_actions;
use crate::features::inspections::{java_diagnostics, xml_diagnostics};
use crate::features::navigation::{attribute_at, placeholder_at};
use crate::syntax::xml::parse_mapper;
use openidea_plugin::Location;
use openidea_plugin::Range;
use openidea_plugin::language_features::Document as LanguageDocument;
use openidea_plugin::mock::MockHost;
use openidea_plugin::providers::Document;

#[test]
fn known_names_are_not_reported_as_unknown_parameters() {
    let mock = MockHost::install();
    mock.set_project_root(Some("/p"));
    mock.add_file("/p/a/DemoMapper.java", "package a;\npublic interface DemoMapper {\n  int f(@Param(\"key\") Long id, @Param(\"rows\") List<A> rows);\n  int one(Long id);\n  int bad(@Param(\"a\") Long a);\n  int all();\n}");
    let xml = "<mapper namespace=\"a.DemoMapper\">\n<update id=\"f\">update t where id = #{key} and x = #{param2} ${@a.B@c(key)} <bind name=\"b\" value=\"1\"/> #{b}\n<foreach collection=\"rows\" item=\"row\" index=\"i\">#{row.id} #{i}<foreach collection=\"row.xs\" item=\"x\">#{x}</foreach></foreach></update>\n<update id=\"one\">update t where id = #{anything}</update>\n<update id=\"bad\">update t where a = #{b}</update>\n<update id=\"all\">update t</update></mapper>";
    mock.open_editor("/p/M.xml", "xml", xml, &[]);
    let doc = mock.provider_document().unwrap();
    let messages: Vec<_> = xml_diagnostics(&doc)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("无法解析参数 b"));
    assert!(messages[1].contains("没有 WHERE"));
}

#[test]
fn xml_diagnostics_report_unknown_statement_parameter() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/AreaMapper.java",
        "package example; @Mapper interface AreaMapper { void find(@Param(\"id\") Long id); }",
    );
    let text = "<mapper namespace=\"example.AreaMapper\"><select id=\"find\">SELECT * FROM t WHERE a = #{missing}</select></mapper>";
    mock.open_editor("/project/AreaMapper.xml", "xml", text, &[]);
    let doc = mock.provider_document().unwrap();
    let found = xml_diagnostics(&doc);
    assert!(found.iter().any(|item| item.message.contains("missing")));
}

#[test]
fn xml_inspections_flag_raw_interpolation_missing_where_and_numeric_test() {
    let mock = MockHost::install();
    mock.add_file(
        "/project/AreaMapper.java",
        "package example;\n@Mapper interface AreaMapper {\n  void updateById(Integer id, String name);\n  void deleteAll();\n  void findById(Integer id);\n}\n",
    );
    let text = concat!(
        "<mapper namespace=\"example.AreaMapper\">\n",
        "  <update id=\"updateById\">UPDATE t SET name = '${name}' WHERE id = #{id}</update>\n",
        "  <delete id=\"deleteAll\">DELETE FROM t</delete>\n",
        "  <select id=\"findById\">SELECT * FROM t <where><if test=\"id != ''\">AND id = #{id}</if></where></select>\n",
        "</mapper>"
    );
    mock.open_editor("/project/AreaMapper.xml", "xml", text, &[]);
    let doc = mock.provider_document().unwrap();
    let found = xml_diagnostics(&doc);
    assert!(
        found
            .iter()
            .any(|d| d.code.as_deref() == Some("mybatisx.raw-interpolation"))
    );
    assert!(
        found
            .iter()
            .any(|d| d.code.as_deref() == Some("mybatisx.missing-where"))
    );
    assert!(
        found
            .iter()
            .any(|d| d.code.as_deref() == Some("mybatisx.numeric-empty-string"))
    );
}

#[test]
fn wrapper_null_condition_reports_diagnostic() {
    let mock = MockHost::install();
    let source = "package example;\nclass Svc {\n  void f() {\n    LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();\n    w.eq(User::getName, null);\n  }\n}\n";
    mock.open_editor("/project/Svc.java", "java", source, &[]);
    let doc = mock.provider_document().unwrap();
    let found = java_diagnostics(&doc);
    assert!(
        found
            .iter()
            .any(|d| d.code.as_deref() == Some("mybatisx.wrapper-null")),
        "应报告 eq(col, null)，实际：{found:?}"
    );
}

/// 在真实项目上统计检查结果，找误报：`MYBATIS_PROJECT=目录 cargo test real_project -- --ignored --nocapture`。
#[test]
#[ignore = "needs MYBATIS_PROJECT"]
fn real_project_inspections() {
    let root = std::env::var("MYBATIS_PROJECT").unwrap().replace('\\', "/");
    let mock = MockHost::install();
    mock.set_project_root(Some(&root));
    let (mut dirs, mut files) = (vec![std::path::PathBuf::from(&root)], Vec::new());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let (path, name) = (
                entry.path(),
                entry.file_name().to_string_lossy().into_owned(),
            );
            if path.is_dir() {
                if !name.starts_with('.') && name != "target" && name != "test" {
                    dirs.push(path);
                }
            } else if name.ends_with(".java") || name.ends_with(".xml") {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let path = path.to_string_lossy().replace('\\', "/");
                mock.add_file(&path, &text);
                files.push((path, text));
            }
        }
    }
    let xml: Vec<_> = files
        .iter()
        .filter(|(p, _)| p.ends_with(".xml"))
        .cloned()
        .collect();
    mock.on_search(move |query, _| {
        let matches = xml.iter().filter_map(|(path, text)| {
            let needle = if query.regex {
                "namespace="
            } else {
                query.pattern.as_str()
            };
            let line = text.lines().find(|line| line.contains(needle))?;
            Some((path, line))
        });
        Ok(openidea_plugin::TextSearch {
            matches: matches
                .map(|(path, line)| openidea_plugin::TextMatch {
                    location: Location {
                        path: path.clone(),
                        range: Range::default(),
                    },
                    line: line.to_owned(),
                })
                .collect(),
            limit_hit: false,
        })
    });
    // 逐个文件跑一遍其余功能，记下会崩溃的。
    let mut crashed = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut run = |what: &str, path: &str, f: &dyn Fn()| {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
            let name = path.rsplit('/').next().unwrap().to_owned();
            crashed.entry(what.to_owned()).or_default().push(name);
        }
    };
    for (path, text) in &files {
        use openidea_plugin::language_features::LanguageFeatures;
        let language = if path.ends_with(".xml") {
            "xml"
        } else {
            "java"
        };
        let doc = LanguageDocument {
            path: path.clone(),
            language: language.into(),
            version: 1,
            text: text.clone(),
        };
        run("symbols", path, &|| {
            crate::features::language::MybatisLanguage.document_symbols(&doc);
        });
        if language == "xml" {
            run("format", path, &|| {
                crate::features::language::format_mapper(text);
            });
            run("gutter", path, &|| {
                xml_gutter_actions(&doc);
            });
            run("sketch", path, &|| {
                if let Some(xml) = parse_mapper(text) {
                    for statement in &xml.statements {
                        let _ = crate::sql::preview::sketch(text, &xml, statement);
                    }
                }
            });
            // 每隔一段问一次补全，覆盖标签、属性、占位符和中文注释。
            run("completion", path, &|| {
                let positions = text.char_indices().map(|(i, _)| i).step_by(997);
                for at in positions.take(12) {
                    attribute_at(text, at);
                    placeholder_at(text, at);
                }
            });
        } else {
            run("wrapper", path, &|| {
                crate::sql::wrapper::source::null_condition_calls(text);
            });
            if text.contains("Wrapper") {
                run("wrapper-panel", path, &|| {
                    let params = serde_json::json!({ "path": path });
                    let _ = crate::panel::wrappers::analyze_wrappers(&params, &mock.invocation());
                });
            }
        }
    }
    println!("crashed: {crashed:?}");
    // 面板快照走遍全部 Mapper，用来找中文等多字节字符引起的崩溃。
    let snapshot = crate::panel::mappers::full_snapshot(&mock.invocation());
    println!(
        "snapshot: mappers {}, xml {}, issues {}",
        snapshot["mappers"].as_array().unwrap().len(),
        snapshot["xmlMappers"].as_array().unwrap().len(),
        snapshot["issues"].as_array().map_or(0, Vec::len)
    );
    // 面板的动态 SQL 页：每条语句用页面给的默认参数渲染一次。
    let mut render = std::collections::BTreeMap::<String, Vec<String>>::new();
    for mapper in snapshot["xmlMappers"].as_array().unwrap() {
        for statement in mapper["statements"].as_array().unwrap() {
            let values = crate::sql::params::sample_params(
                &mock.invocation(),
                mapper["path"].as_str().unwrap(),
                statement["id"].as_str().unwrap(),
            )
            .unwrap_or_default();
            let params = serde_json::json!({ "path": mapper["path"], "id": statement["id"], "params": values });
            let key =
                match crate::panel::dynamic_sql::render_dynamic_sql(&params, &mock.invocation()) {
                    Ok(_) => "ok".to_owned(),
                    Err(e) => e.to_string().chars().take(22).collect(),
                };
            render
                .entry(key)
                .or_default()
                .push(statement["id"].to_string());
        }
    }
    for (key, ids) in &render {
        println!(
            "dynamic {key}: {} {:?}",
            ids.len(),
            &ids[..ids.len().min(8)]
        );
    }
    // Wrapper 页：每条链渲染一次。
    let mut wrappers = std::collections::BTreeMap::<String, usize>::new();
    for (path, text) in files
        .iter()
        .filter(|(p, t)| p.ends_with(".java") && t.contains("Wrapper"))
    {
        for chain in crate::sql::wrapper::analyze::analyze(text, path) {
            let params = serde_json::json!({ "chain": chain.to_json() });
            let out = crate::panel::wrappers::render_wrapper(&params, &mock.invocation()).unwrap();
            *wrappers.entry("chains".into()).or_default() += 1;
            for name in out["skipped"].as_array().unwrap() {
                *wrappers.entry(format!("skipped {name}")).or_default() += 1;
            }
            for name in out["warnings"].as_array().unwrap() {
                let short: String = name.as_str().unwrap().chars().take(16).collect();
                *wrappers.entry(format!("warn {short}")).or_default() += 1;
            }
            if wrappers["chains"] % 400 == 1 {
                println!(
                    "sample {}",
                    out["sql"]
                        .as_str()
                        .unwrap_or("")
                        .replace('\n', " ")
                        .chars()
                        .take(260)
                        .collect::<String>()
                );
            }
        }
    }
    let mut top: Vec<_> = wrappers.into_iter().collect();
    top.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    println!("wrappers {:?}", &top[..top.len().min(16)]);
    let mut counts = std::collections::BTreeMap::<String, Vec<String>>::new();
    for (path, text) in files.iter().filter(|(p, _)| p.contains("Mapper.")) {
        let language = if path.ends_with(".xml") {
            "xml"
        } else {
            "java"
        };
        let doc = Document {
            path: path.clone(),
            language: language.into(),
            version: 1,
            text: text.clone(),
        };
        let found = if language == "xml" {
            xml_diagnostics(&doc)
        } else {
            java_diagnostics(&doc)
        };
        for d in found {
            let file = path.rsplit('/').next().unwrap();
            counts
                .entry(format!("{language} {}", d.code.clone().unwrap_or_default()))
                .or_default()
                .push(format!("{file}:{} {}", d.range.start.line + 1, d.message));
        }
    }
    for (code, found) in counts {
        println!("{code}: {}", found.len());
        for line in found.iter().step_by((found.len() / 8).max(1)).take(9) {
            println!("    {line}");
        }
    }
}
