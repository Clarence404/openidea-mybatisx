//! 插件自己拼的文字（报错、通知、检查提示）跟随 OpenIDEA 的语言：中文界面用中文，其他用英文。
//! 清单和设置页的文字由宿主按 `locales/zh-CN.json` 翻译，不走这里。

/// 界面是不是中文。每次现取，切换语言后立即生效。
#[cfg(not(test))]
pub fn is_zh() -> bool {
    openidea_plugin::host::locale()
        .to_ascii_lowercase()
        .starts_with("zh")
}

#[cfg(test)]
thread_local! {
    static ZH: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// 测试默认按中文断言，需要英文的用 [`set_zh`]。
#[cfg(test)]
pub fn is_zh() -> bool {
    ZH.get()
}

#[cfg(test)]
pub fn set_zh(zh: bool) {
    ZH.set(zh);
}

/// `tr!("中文 {name}", "English {name}")`：写法同 `format!`，两种语言的占位符由编译器检查。
#[macro_export]
macro_rules! tr {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_zh() {
            format!($zh $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn is_chinese(line: &str) -> bool {
        line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    }

    fn read(path: &str) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(root.join(path)).unwrap()
    }

    /// 目录和它下面各级目录里的文件：只看一级的话，搬进子目录的就悄悄不查了。
    fn files(dir: &str, extension: &str) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut out = Vec::new();
        for entry in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                out.extend(files(&path, extension));
            } else if path.ends_with(extension) {
                out.push(path);
            }
        }
        out
    }

    /// 去掉 `open` 到与之配对的 `)`，字符串里的括号不算。
    fn without_calls(text: &str, open: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(open) {
            out.push_str(&rest[..at]);
            let body = &rest[at + open.len()..];
            let (mut depth, mut quote, mut escaped) = (1, None, false);
            let mut end = body.len();
            for (i, c) in body.char_indices() {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else {
                    match c {
                        '"' | '`' => quote = Some(c),
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                }
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            }
            rest = &body[end..];
        }
        out + rest
    }

    fn leftovers(text: &str) -> Vec<String> {
        text.lines()
            .map(|line| line.split("// ").next().unwrap_or("").trim())
            .filter(|line| !line.starts_with("//") && !line.starts_with("<!--"))
            .filter(|line| is_chinese(line))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn every_text_in_the_code_has_an_english_one() {
        for path in files("src", ".rs") {
            if ["i18n.rs", "tests.rs", "test_support.rs"]
                .iter()
                .any(|name| path.ends_with(name))
            {
                continue;
            }
            let text = read(&path).replace("\r\n", "\n");
            // 测试模块都放在文件末尾。
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
            // 生成代码的默认模板是中文，由 `templates::default_template` 换成英文。
            let code = match path.as_str() {
                "src/codegen/templates.rs" => &code[code.find("pub fn label").unwrap()..],
                _ => code,
            };
            let left = leftovers(&without_calls(code, "tr!("));
            assert!(left.is_empty(), "{path}: {left:#?}");
        }
    }

    #[test]
    fn every_text_in_the_pages_has_an_english_one() {
        for path in files("web", ".js").into_iter().chain(files("web", ".html")) {
            // 标签名在 TABS 里已是中英成对；演示数据只在浏览器里直接打开时用。
            let text = read(&path);
            let text = match path.as_str() {
                "web/i18n.js" => continue,
                "web/app.js" => {
                    let (before, rest) = text.split_once("const DEMO_SNAPSHOT").unwrap();
                    format!("{before}{}", rest.split_once("\n};").unwrap().1)
                }
                _ => text,
            };
            let left: Vec<_> = leftovers(&without_calls(&text, "text("))
                .into_iter()
                // 还不知道语言时的提示写成双语。
                .filter(|line| {
                    !["Retry", "Could not read", "Reading mappers"]
                        .iter()
                        .any(|english| line.contains(english))
                })
                .collect();
            assert!(left.is_empty(), "{path}: {left:#?}");
        }
    }

    #[test]
    fn manifest_and_settings_are_english_with_a_chinese_translation() {
        let zh: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&read("locales/zh-CN.json")).unwrap();
        let schema: serde_json::Value =
            serde_json::from_str(&read("settings.schema.json")).unwrap();
        for (key, setting) in schema["properties"].as_object().unwrap() {
            for field in ["title", "description"] {
                let text = setting[field].as_str().unwrap();
                assert!(!is_chinese(text), "{key}.{field} 要写英文：{text}");
                assert!(zh.contains_key(text), "{key}.{field} 缺少中文：{text}");
            }
        }
        let manifest = read("plugin.toml").replace("\r\n", "\n");
        let reasons = manifest.split_once("[capabilities.reasons]\n").unwrap().1;
        for line in reasons.lines().take_while(|line| !line.is_empty()) {
            let text = line.split_once(" = ").unwrap().1.trim_matches('"');
            assert!(zh.contains_key(text), "权限说明缺少中文：{text}");
        }
        for line in manifest.lines() {
            assert!(!is_chinese(line) || line.trim().starts_with('#'), "{line}");
            let title = line.strip_prefix("title = \"");
            let Some(text) = title.or(line.strip_prefix("alt = \"")) else {
                continue;
            };
            let text = text.trim_end().trim_end_matches('"');
            // 产品名不翻译。
            assert!(
                zh.contains_key(text) || ["MyBatisX", "MyBatis"].contains(&text),
                "菜单或截图说明缺少中文：{text}"
            );
        }
    }

    #[test]
    fn messages_follow_the_language() {
        let name = "id";
        assert_eq!(
            tr!("缺少参数：{name}", "Missing parameter: {name}"),
            "缺少参数：id"
        );
        super::set_zh(false);
        assert_eq!(
            tr!("缺少参数：{name}", "Missing parameter: {name}"),
            "Missing parameter: id"
        );
        super::set_zh(true);
    }
}
