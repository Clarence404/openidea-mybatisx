//! 项目树与标签页里的小鸟，和 MybatisX 一样看内容：根标签是 `<mapper>` 的 XML，不管文件名和目录。
//!
//! MybatisX 的 Mapper 接口也有小鸟，但 OpenIDEA 的 Java 文件固定用代码图标，插件设了也不显示。
use std::collections::BTreeSet;
use std::sync::Mutex;

use crate::project::mappers::mapper_xmls;
use openidea_plugin::{FileDecoration, host};

const SET: &str = "mybatis";
const ICON: &str = "mapper-xml";
/// 激活后稍等再找，不拖慢把插件唤醒的那次补全或跳转。
pub const TIMER: &str = "file-icons";
pub const DELAY_MS: u32 = 1_000;

/// 已经设过图标的文件，编辑时不重复通知宿主。
static SHOWN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn shown() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// 一次找出各项目的全部 Mapper XML，不等后台索引逐个扫到。
pub fn show_all() {
    // 开着几个大项目时，搜索加起来可能超过普通调用的 5 秒；任务期间放宽到 60 秒。
    let _task = host::begin_task(
        &tr!(
            "MyBatisX: 查找 Mapper XML",
            "MyBatisX: Looking for mapper XML"
        ),
        false,
    );
    let mut paths = BTreeSet::new();
    for project in host::projects().unwrap_or_default() {
        paths.extend(mapper_xmls(&project).by_namespace.into_values().flatten());
    }
    let icons: Vec<_> = paths
        .iter()
        .take(10_000)
        .map(|path| (path.clone(), ICON.to_owned()))
        .collect();
    if host::set_file_icons(SET, &icons).is_ok() {
        *shown() = paths;
    } else {
        // 整批是一起成败的，比如刚好有文件被删掉；这时逐个设。
        paths.iter().for_each(|path| show(path));
    }
}

fn show(path: &str) {
    if shown().contains(path) {
        return;
    }
    // 图标只是装饰，设不上（比如文件刚被删掉）不影响别的。
    if host::set_file_icon(path, SET, ICON, None).is_ok() {
        shown().insert(path.to_owned());
    }
}

/// 索引到一个 XML：新建或改动过的文件在这里更新。
pub fn xml_seen(path: &str, is_mapper: bool) {
    if is_mapper {
        show(path);
    } else if shown().remove(path) {
        let plain = FileDecoration {
            badge: None,
            style: String::new(),
            tooltip: None,
        };
        let _ = host::set_file_decoration(path, SET, &plain);
    }
}

#[cfg(test)]
mod tests {
    use openidea_plugin::indexing::{Document, DocumentIndexer};
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::{Location, TextMatch, TextSearch};

    use crate::features::index::MybatisIndexer;

    fn birds(host: &MockHost) -> Vec<String> {
        let mut paths: Vec<_> = host
            .file_icons()
            .into_keys()
            .map(|(a, b)| if a == super::SET { b } else { a })
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn birds_follow_the_content_not_the_name() {
        let host = MockHost::install();
        host.set_project_root(Some("/icons"));
        for (path, text) in [
            (
                "/icons/Org.xml",
                "<mapper namespace=\"a.OrgMapper\"></mapper>",
            ),
            ("/icons/FakeMapper.xml", "<beans></beans>"),
        ] {
            host.add_file(path, text);
            MybatisIndexer.index(&Document {
                path: path.into(),
                text: text.into(),
                symbols: vec![],
            });
        }
        assert_eq!(birds(&host), ["/icons/Org.xml"]);
    }

    #[test]
    fn one_search_finds_every_mapper_xml() {
        let host = MockHost::install();
        host.set_project_root(Some("/all"));
        for file in ["A", "B", "Ref"] {
            host.add_file(&format!("/all/{file}.xml"), "");
        }
        let searches = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = searches.clone();
        host.on_search(move |_, _| {
            count.set(count.get() + 1);
            let hit = |path: &str, line: &str| TextMatch {
                location: Location {
                    path: path.into(),
                    range: Default::default(),
                },
                line: line.into(),
            };
            Ok(TextSearch {
                matches: vec![
                    hit("/all/target/classes/A.xml", "<mapper namespace=\"x.A\">"),
                    hit("/all/A.xml", "<mapper namespace=\"x.A\">"),
                    hit("/all/B.xml", "        namespace = 'x.B'>"),
                    hit("/all/Ref.xml", "<cache-ref namespace=\"x.C\"/>"),
                ],
                limit_hit: false,
            })
        });
        super::show_all();
        assert_eq!(birds(&host), ["/all/A.xml", "/all/B.xml"]);
        assert_eq!(searches.get(), 1);
    }
}
