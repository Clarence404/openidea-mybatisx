//! 项目里的路径。

/// 项目里的相对路径；不在项目里时原样返回。
pub fn relative_path(path: &str, root: &str) -> String {
    let path = path.replace('\\', "/");
    let root = root.replace('\\', "/");
    let inside = path
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|rest| rest.strip_prefix('/'));
    match inside {
        Some(rest) if !root.is_empty() && !rest.is_empty() => rest.to_owned(),
        _ => path,
    }
}

/// 编译输出里的文件是源文件的副本。项目自己可以放在叫 `build` 的目录下，所以只看项目内的路径。
pub fn is_build_output(root: &str, path: &str) -> bool {
    let inside = path.strip_prefix(root).unwrap_or(path);
    ["/target/", "/build/resources/", "/build/classes/"]
        .iter()
        .any(|dir| inside.contains(dir))
}

#[cfg(test)]
mod tests {
    use super::relative_path;

    /// 宿主改开着的文件时不收绝对路径，搜索结果给的正是绝对路径。
    #[test]
    fn paths_in_the_project_become_relative() {
        let root = "C:\\work\\shop";
        assert_eq!(relative_path("C:/work/shop/src/A.xml", root), "src/A.xml");
        assert_eq!(
            relative_path("C:\\work\\shop\\src\\A.xml", "C:/work/shop/"),
            "src/A.xml"
        );
        assert_eq!(relative_path("src/A.xml", root), "src/A.xml");
        assert_eq!(
            relative_path("C:/work/shop2/A.xml", root),
            "C:/work/shop2/A.xml"
        );
    }
}
