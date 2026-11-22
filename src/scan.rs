//! 收集待打包文件，并分析常见应忽略项与大体积项。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::archive::{TEMP_PREFIX, TEMP_SUFFIX};

/// 超过此体积的文件 / 文件夹会在打包前警告
pub const LARGE: u64 = 100 * 1024 * 1024;

/// 一个待打包的普通文件
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// 相对于源目录的路径
    pub rel: PathBuf,
    /// 收集时的文件大小（字节）
    pub size: u64,
}

/// 遍历结果
#[derive(Debug, Default)]
pub struct Scan {
    /// 按路径排序的文件列表
    pub files: Vec<FileEntry>,
    /// 被跳过的符号链接数量
    pub symlinks: usize,
}

/// 遍历目录：遵守各级 `.gitignore`，跳过 `.git/`、输出文件与 `excludes` 匹配的项。
///
/// 不读取上级目录、全局 gitignore 与 `.git/info/exclude`，保证结果只取决于目录内容。
pub fn collect(dir: &Path, out_abs: &Path, excludes: &[String]) -> Result<Scan> {
    let ex = exclude_matcher(dir, excludes)?;
    let out_abs = out_abs.to_path_buf();
    let walker = WalkBuilder::new(dir)
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .ignore(false)
        .follow_links(false)
        .filter_entry(move |e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            let is_file = e.file_type().is_some_and(|t| t.is_file());
            e.file_name() != ".git"
                && e.path() != out_abs
                && !(is_file && is_temp_archive(e.file_name()))
                && !ex.matched(e.path(), is_dir).is_ignore()
        })
        .build();

    let mut scan = Scan::default();
    for entry in walker {
        let entry = entry.context("遍历目录失败")?;
        let Some(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            scan.symlinks += 1;
        } else if ft.is_file() {
            let path = entry.path();
            let size = entry
                .metadata()
                .with_context(|| format!("读取 {} 的元数据失败", path.display()))?
                .len();
            let rel = path
                .strip_prefix(dir)
                .with_context(|| format!("{} 不在 {} 之下", path.display(), dir.display()))?
                .to_path_buf();
            scan.files.push(FileEntry { rel, size });
        }
    }
    scan.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(scan)
}

/// 是否为 zc 写入中途被强制终止（如 kill -9、断电）遗留的临时归档 `.zc-*.tmp`
fn is_temp_archive(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| {
        n.starts_with(TEMP_PREFIX) && n.ends_with(TEMP_SUFFIX) && n.len() > TEMP_PREFIX.len() + TEMP_SUFFIX.len()
    })
}

fn exclude_matcher(dir: &Path, excludes: &[String]) -> Result<Gitignore> {
    let mut b = GitignoreBuilder::new(dir);
    for p in excludes.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        // 方便 Windows 下写 src\gen
        b.add_line(None, &p.replace('\\', "/"))
            .with_context(|| format!("排除规则 {p:?} 无效"))?;
    }
    b.build().context("构建排除规则失败")
}

/// 用常见忽略规则构建匹配器
pub fn common_matcher(dir: &Path, rules: &[String]) -> Result<Gitignore> {
    let mut b = GitignoreBuilder::new(dir);
    for p in rules {
        b.add_line(None, p).with_context(|| format!("配置规则 {p:?} 无效"))?;
    }
    b.build().context("构建常见忽略规则失败")
}

/// 文件（或其任一上级目录）是否命中常见忽略规则
pub fn is_common(gi: &Gitignore, rel: &Path) -> bool {
    gi.matched_path_or_any_parents(rel, false).is_ignore()
}

/// 统计每条常见忽略规则命中的文件数
pub fn common_hits(gi: &Gitignore, files: &[FileEntry]) -> BTreeMap<String, usize> {
    let mut hits = BTreeMap::new();
    for f in files {
        if let ignore::Match::Ignore(g) = gi.matched_path_or_any_parents(&f.rel, false) {
            *hits.entry(g.original().to_owned()).or_insert(0) += 1;
        }
    }
    hits
}

/// 找出体积 ≥ `limit` 的项，按体积降序（同体积按名称）：
///
/// - 单个文件达到 `limit` 直接列出；
/// - 其余小文件自底向上累加到所在文件夹，达到 `limit` 的最深文件夹列出（以 `/` 结尾），不再计入上层；
/// - 已有项被列出的文件夹，其余量不再上传，免得把父文件夹凑成一个“大项”、排除时误删整片。
pub fn large_items(files: &[FileEntry], limit: u64) -> Vec<(String, u64)> {
    let mut items = Vec::new();
    let mut dirs: BTreeMap<&Path, u64> = BTreeMap::new();
    let mut blocked: HashSet<&Path> = HashSet::new();
    for f in files {
        let parent = f.rel.parent().unwrap_or(Path::new(""));
        if f.size >= limit {
            items.push((rel_str(&f.rel), f.size));
            blocked.insert(parent);
            continue;
        }
        *dirs.entry(parent).or_insert(0) += f.size;
        for a in parent.ancestors().skip(1) {
            dirs.entry(a).or_insert(0);
        }
    }
    // 最深的先处理，未达标的体积并入父文件夹
    let mut order: Vec<&Path> = dirs.keys().copied().collect();
    order.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in order {
        let Some(parent) = d.parent() else { continue }; // 根目录本身不报
        let size = dirs[d];
        if size >= limit {
            items.push((format!("{}/", rel_str(d)), size));
        } else if !blocked.contains(d) {
            *dirs.get_mut(parent).expect("祖先目录已登记") += size;
            continue;
        }
        blocked.insert(parent);
    }
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
}

/// `large_items` 返回的项是否覆盖该文件（文件夹项以 `/` 结尾，按前缀匹配）
pub fn is_large(items: &[(String, u64)], rel: &Path) -> bool {
    let p = rel_str(rel);
    items.iter().any(|(i, _)| {
        if i.ends_with('/') {
            p.starts_with(i.as_str())
        } else {
            p == *i
        }
    })
}

/// 相对路径转为 `/` 分隔的字符串
pub fn rel_str(rel: &Path) -> String {
    let parts: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    parts.join("/")
}

/// 归档内的条目名：`<name>/<rel>`
pub fn entry_name(name: &str, rel: &Path) -> String {
    format!("{name}/{}", rel_str(rel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DEFAULT_IGNORE_FILE, parse};
    use std::fs;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, rel).unwrap();
    }

    fn rels(scan: &Scan) -> Vec<String> {
        scan.files.iter().map(|f| rel_str(&f.rel)).collect()
    }

    fn entries(paths: &[&str]) -> Vec<FileEntry> {
        paths
            .iter()
            .map(|p| FileEntry {
                rel: PathBuf::from(p),
                size: 1,
            })
            .collect()
    }

    #[test]
    fn entry_name_uses_forward_slash_and_prefix() {
        let rel: PathBuf = ["a", "b", "c.txt"].iter().collect();
        assert_eq!(entry_name("proj", &rel), "proj/a/b/c.txt");
        assert_eq!(entry_name("proj", Path::new("x")), "proj/x");
        assert_eq!(rel_str(&rel), "a/b/c.txt");
    }

    #[test]
    fn collect_respects_gitignore_git_and_output() {
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        fs::write(d.join(".gitignore"), "*.tmp\n/build/\n").unwrap();
        for f in [
            ".git/HEAD",
            "a.tmp",
            "build/o",
            "sub/build/o",
            "sub/b.tmp",
            "src/m.rs",
            ".env",
            "out.zip",
        ] {
            touch(&d, f);
        }
        let scan = collect(&d, &d.join("out.zip"), &[]).unwrap();
        assert_eq!(rels(&scan), [".env", ".gitignore", "src/m.rs", "sub/build/o"]);
        let m = scan.files.iter().find(|f| f.rel == Path::new("src/m.rs")).unwrap();
        assert_eq!(m.size, "src/m.rs".len() as u64);
    }

    #[test]
    fn collect_nested_gitignore_and_negation() {
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        fs::write(d.join(".gitignore"), "*.log\n").unwrap();
        touch(&d, "a/.gitignore");
        fs::write(d.join("a/.gitignore"), "local.txt\n!keep.log\n").unwrap();
        for f in [
            "x.log",
            "local.txt",
            "a/local.txt",
            "a/b/local.txt",
            "a/keep.log",
            "a/b/keep.log",
            "a/c.log",
        ] {
            touch(&d, f);
        }
        let scan = collect(&d, &d.join("none.zip"), &[]).unwrap();
        assert_eq!(
            rels(&scan),
            [".gitignore", "a/.gitignore", "a/b/keep.log", "a/keep.log", "local.txt"]
        );
    }

    #[test]
    fn collect_skips_leftover_temp_archives() {
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        for f in [".zc-a1B2c3.tmp", "sub/.zc-x.tmp", ".zc-.tmp", "a.tmp", ".zc-keep.txt"] {
            touch(&d, f);
        }
        fs::create_dir(d.join(".zc-dir.tmp")).unwrap();
        touch(&d, ".zc-dir.tmp/in.txt");
        assert_eq!(
            rels(&collect(&d, &d.join("none.zip"), &[]).unwrap()),
            [".zc-.tmp", ".zc-dir.tmp/in.txt", ".zc-keep.txt", "a.tmp"]
        );
    }

    #[test]
    fn collect_ignores_dot_ignore_files() {
        // 只认 .gitignore，不认 ripgrep 的 .ignore
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        fs::write(d.join(".ignore"), "a.txt\n").unwrap();
        touch(&d, "a.txt");
        assert_eq!(
            rels(&collect(&d, &d.join("none.zip"), &[]).unwrap()),
            [".ignore", "a.txt"]
        );
    }

    #[test]
    fn collect_excludes() {
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        for f in [
            "logs/a",
            "src/logs/b",
            "src/gen/g.rs",
            "src/m.rs",
            "old.bak",
            "src/x.bak",
            "docs/n.md",
            "docs/r.md",
        ] {
            touch(&d, f);
        }
        let ex = |p: &[&str]| {
            let p: Vec<String> = p.iter().map(|s| (*s).to_string()).collect();
            rels(&collect(&d, &d.join("none.zip"), &p).unwrap())
        };
        assert_eq!(
            ex(&["logs"]),
            [
                "docs/n.md",
                "docs/r.md",
                "old.bak",
                "src/gen/g.rs",
                "src/m.rs",
                "src/x.bak"
            ]
        );
        assert_eq!(
            ex(&["/logs"]),
            [
                "docs/n.md",
                "docs/r.md",
                "old.bak",
                "src/gen/g.rs",
                "src/logs/b",
                "src/m.rs",
                "src/x.bak"
            ]
        );
        assert_eq!(
            ex(&["*.bak", r"src\gen", "docs/n.md", " ", ""]),
            ["docs/r.md", "logs/a", "src/logs/b", "src/m.rs"]
        );
        assert_eq!(ex(&["src/"]), ["docs/n.md", "docs/r.md", "logs/a", "old.bak"]);
    }

    #[cfg(unix)]
    #[test]
    fn collect_skips_and_counts_symlinks() {
        let t = tempfile::tempdir().unwrap();
        let d = fs::canonicalize(t.path()).unwrap();
        touch(&d, "real/a.txt");
        std::os::unix::fs::symlink(d.join("real"), d.join("link-dir")).unwrap();
        std::os::unix::fs::symlink(d.join("real/a.txt"), d.join("link-file")).unwrap();
        let scan = collect(&d, &d.join("none.zip"), &[]).unwrap();
        assert_eq!(rels(&scan), ["real/a.txt"]);
        assert_eq!(scan.symlinks, 2);
    }

    #[test]
    fn common_hits_counts_per_rule() {
        let files = entries(&[
            "node_modules/a.js",
            "node_modules/x/b.js",
            "web/node_modules/c.js",
            ".env",
            "sub/.env",
            "app.log",
            "target/debug/zc",
            "src/main.rs",
            "README.md",
            "a.pyc",
            "pkg/foo.egg-info/PKG-INFO",
            "cmake-build-debug/x.o",
            "py/.pytest_cache/v",
        ]);
        let gi = common_matcher(Path::new("root"), &parse(DEFAULT_IGNORE_FILE)).unwrap();
        let want: BTreeMap<String, usize> = [
            ("node_modules/", 3),
            (".env", 2),
            ("*.log", 1),
            ("target/", 1),
            ("*.pyc", 1),
            ("*.egg-info/", 1),
            ("cmake-build-*/", 1),
            (".pytest_cache/", 1),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_string(), *v))
        .collect();
        assert_eq!(common_hits(&gi, &files), want);
        assert!(is_common(&gi, Path::new("web/node_modules/c.js")));
        assert!(!is_common(&gi, Path::new("src/main.rs")));
    }

    #[test]
    fn common_hits_empty_for_clean_tree() {
        let files = entries(&[
            "src/main.rs",
            "Cargo.toml",
            "targets.txt",
            "building/x",
            "outline.md",
            "src/cache.rs",
        ]);
        let gi = common_matcher(Path::new("r"), &parse(DEFAULT_IGNORE_FILE)).unwrap();
        assert_eq!(common_hits(&gi, &files), BTreeMap::new());
    }

    #[test]
    fn large_items_files_and_deepest_dirs() {
        let files: Vec<FileEntry> = [
            ("big.img", 120), // 单个大文件
            ("a/b/x", 60),    // a/b 合计 120 → 报 a/b，不再计入 a
            ("a/b/y", 60),
            ("a/z", 50),   // a 余下 50，不报
            ("c/d/1", 40), // c/d 只有 40，并入 c 合计 110 → 报 c
            ("c/2", 70),
            ("small", 10),
            ("w/p/huge", 150), // w/p 已有大文件 → 其余 60 不上传
            ("w/p/s/1", 60),
            ("w/t", 50),      // w 只有 50，不报
            ("x/y/big", 200), // x 虽有子项被列出，自身未阻塞的子文件夹仍累加
            ("x/z1/1", 60),
            ("x/z2/1", 60),
        ]
        .iter()
        .map(|(p, n)| FileEntry {
            rel: PathBuf::from(p),
            size: *n,
        })
        .collect();
        let got = large_items(&files, 100);
        let want = [
            ("x/y/big", 200),
            ("w/p/huge", 150),
            ("a/b/", 120),
            ("big.img", 120),
            ("x/", 120),
            ("c/", 110),
        ];
        assert_eq!(got, want.map(|(s, n)| (s.to_string(), n)));
        assert_eq!(large_items(&files, 1000), []);

        assert!(is_large(&got, Path::new("a/b/x")));
        assert!(is_large(&got, Path::new("big.img")));
        assert!(!is_large(&got, Path::new("a/z")));
        assert!(!is_large(&got, Path::new("a/bb/x")), "前缀匹配必须以 / 为界");
    }
}
