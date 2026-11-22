//! 端到端测试：运行真实的 zc 二进制，再把生成的归档读回来校验。
#![allow(clippy::case_sensitive_file_extension_comparisons)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

type Entries = BTreeMap<String, Vec<u8>>;

/// 在临时目录下创建 `proj/` 并写入文件；返回 (临时根目录, proj 路径)
fn project(files: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("proj");
    fs::create_dir(&proj).unwrap();
    for (rel, content) in files {
        write(&proj, rel, content);
    }
    (tmp, proj)
}

fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

/// 在 cwd 下运行 zc；stdin 为 None 时接空输入（等同于回车，即拒绝）。
/// 每次使用全新的临时配置目录，不碰真实的 ~/.zc
fn zc(cwd: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let home = tempfile::tempdir().unwrap();
    zc_home(cwd, home.path(), args, stdin)
}

/// 同 `zc`，但指定配置目录（`ZC_HOME`）
fn zc_home(cwd: &Path, home: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_zc"))
        .args(args)
        .env("ZC_HOME", home)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut s = child.stdin.take().unwrap();
        if let Some(input) = stdin {
            s.write_all(input.as_bytes()).unwrap();
        }
    }
    child.wait_with_output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[track_caller]
fn assert_ok(o: &Output) {
    assert!(
        o.status.success(),
        "退出码 {:?}\nstdout:\n{}\nstderr:\n{}",
        o.status,
        stdout(o),
        stderr(o)
    );
}

#[track_caller]
fn assert_fail(o: &Output, msg: &str) {
    assert_eq!(
        o.status.code(),
        Some(1),
        "预期退出码 1\nstdout:\n{}\nstderr:\n{}",
        stdout(o),
        stderr(o)
    );
    assert!(stderr(o).contains(msg), "stderr 未包含 {msg:?}:\n{}", stderr(o));
}

/// 用户取消：退出码 3，且提示已取消
#[track_caller]
fn assert_cancelled(o: &Output) {
    assert_eq!(
        o.status.code(),
        Some(3),
        "预期退出码 3\nstdout:\n{}\nstderr:\n{}",
        stdout(o),
        stderr(o)
    );
    assert!(stderr(o).contains("已取消"), "{}", stderr(o));
}

/// 目录下没有残留的临时文件
#[track_caller]
fn assert_no_temp(dir: &Path) {
    let left: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".zc-"))
        .collect();
    assert!(left.is_empty(), "残留临时文件: {left:?}");
}

/// 按扩展名读取任意归档，返回 {条目名: 内容}
fn read_archive(path: &Path) -> Entries {
    let name = path.to_string_lossy().into_owned();
    if name.ends_with(".zip") {
        return read_zip(path).0;
    }
    let f = File::open(path).unwrap();
    let r: Box<dyn Read> = if name.ends_with(".tar") {
        Box::new(f)
    } else if name.ends_with(".tar.gz") {
        Box::new(flate2::read::GzDecoder::new(f))
    } else if name.ends_with(".tar.bz2") {
        Box::new(bzip2::read::BzDecoder::new(f))
    } else if name.ends_with(".tar.xz") {
        Box::new(lzma_rust2::XzReader::new(f, false))
    } else if name.ends_with(".tar.zst") {
        Box::new(zstd::Decoder::new(f).unwrap())
    } else {
        panic!("未知扩展名: {name}");
    };
    let mut out = Entries::new();
    for e in tar::Archive::new(r).entries().unwrap() {
        let mut e = e.unwrap();
        let p = e.path().unwrap().to_string_lossy().replace('\\', "/");
        let mut buf = Vec::new();
        e.read_to_end(&mut buf).unwrap();
        out.insert(p, buf);
    }
    out
}

/// 读取 zip，同时返回每个条目用的压缩方法
fn read_zip(path: &Path) -> (Entries, Vec<zip::CompressionMethod>) {
    let mut z = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut out = Entries::new();
    let mut methods = Vec::new();
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        methods.push(e.compression());
        let mut buf = Vec::new();
        e.read_to_end(&mut buf).unwrap();
        out.insert(e.name().unwrap().into_owned(), buf);
    }
    (out, methods)
}

fn names(e: &Entries) -> Vec<&str> {
    e.keys().map(String::as_str).collect()
}

/// 一个结构稍复杂、可压缩的示例项目
fn sample() -> (TempDir, PathBuf) {
    let big = "hello zc, this line is very compressible.\n".repeat(2000);
    let (tmp, proj) = project(&[
        (".gitignore", "secret.txt\n"),
        ("secret.txt", "s"),
        ("src/main.rs", "fn main() {}"),
        ("src/deep/a/b/c.txt", "deep"),
        ("big.txt", &big),
        ("中文 目录/文件 名.txt", "unicode"),
        (".git/HEAD", "ref"),
    ]);
    (tmp, proj)
}

const SAMPLE_NAMES: [&str; 5] = [
    "proj/.gitignore",
    "proj/big.txt",
    "proj/src/deep/a/b/c.txt",
    "proj/src/main.rs",
    "proj/中文 目录/文件 名.txt",
];

// ───────────────────────── 格式与算法 ─────────────────────────

#[test]
fn every_format_and_algo_roundtrips() {
    let (tmp, proj) = sample();
    let cases = [
        ("zip", "store", "zip"),
        ("zip", "deflate", "zip"),
        ("zip", "bzip2", "zip"),
        ("zip", "xz", "zip"),
        ("zip", "zstd", "zip"),
        ("tar", "store", "tar"),
        ("tar", "deflate", "tar.gz"),
        ("tar", "bzip2", "tar.bz2"),
        ("tar", "xz", "tar.xz"),
        ("tar", "zstd", "tar.zst"),
    ];
    for (f, a, ext) in cases {
        let out = tmp.path().join(format!("{f}-{a}"));
        let o = zc(
            tmp.path(),
            &["proj", "-y", "-f", f, "-a", a, "-o", out.to_str().unwrap()],
            None,
        );
        assert_ok(&o);
        let file = PathBuf::from(format!("{}.{ext}", out.display()));
        assert!(file.is_file(), "{f}/{a}: 未生成 {}", file.display());
        let entries = read_archive(&file);
        assert_eq!(names(&entries), SAMPLE_NAMES, "{f}/{a}");
        for (name, data) in &entries {
            let rel = name.strip_prefix("proj/").unwrap();
            assert_eq!(data, &fs::read(proj.join(rel)).unwrap(), "{f}/{a}: {name} 内容不一致");
        }
    }
}

#[test]
fn zip_entries_use_requested_method() {
    use zip::CompressionMethod as M;
    let (tmp, _proj) = sample();
    for (a, m) in [
        ("store", M::Stored),
        ("deflate", M::Deflated),
        ("bzip2", M::Bzip2),
        ("xz", M::Xz),
        ("zstd", M::Zstd),
    ] {
        let o = zc(tmp.path(), &["proj", "-y", "-a", a, "-o", a], None);
        assert_ok(&o);
        let (_, methods) = read_zip(&tmp.path().join(format!("{a}.zip")));
        assert!(methods.iter().all(|x| *x == m), "{a}: {methods:?}");
    }
}

#[test]
fn compressed_output_has_correct_magic_bytes() {
    let (tmp, _proj) = sample();
    let cases: [(&str, &str, &str, &[u8]); 5] = [
        ("zip", "deflate", "zip", b"PK\x03\x04"),
        ("tar", "deflate", "tar.gz", &[0x1f, 0x8b]),
        ("tar", "bzip2", "tar.bz2", b"BZh"),
        ("tar", "xz", "tar.xz", &[0xfd, b'7', b'z', b'X', b'Z', 0]),
        ("tar", "zstd", "tar.zst", &[0x28, 0xb5, 0x2f, 0xfd]),
    ];
    for (f, a, ext, magic) in cases {
        assert_ok(&zc(tmp.path(), &["proj", "-y", "-f", f, "-a", a, "-o", "m"], None));
        let bytes = fs::read(tmp.path().join(format!("m.{ext}"))).unwrap();
        assert!(bytes.starts_with(magic), "{ext} 魔数不对: {:02x?}", &bytes[..8]);
    }
    assert_ok(&zc(
        tmp.path(),
        &["proj", "-y", "-f", "tar", "-a", "store", "-o", "m"],
        None,
    ));
    let bytes = fs::read(tmp.path().join("m.tar")).unwrap();
    assert_eq!(&bytes[257..262], b"ustar");
}

#[test]
fn default_is_zip_deflate() {
    let (_tmp, proj) = sample();
    assert_ok(&zc(&proj, &["-y"], None));
    let (entries, methods) = read_zip(&proj.join("proj.zip"));
    assert_eq!(names(&entries), SAMPLE_NAMES);
    assert!(methods.iter().all(|m| *m == zip::CompressionMethod::Deflated));
}

#[test]
fn gzip_and_gz_are_aliases_of_deflate() {
    let (tmp, _proj) = sample();
    for alias in ["gzip", "gz"] {
        assert_ok(&zc(
            tmp.path(),
            &["proj", "-y", "-f", "tar", "-a", alias, "-o", alias],
            None,
        ));
        assert_eq!(
            names(&read_archive(&tmp.path().join(format!("{alias}.tar.gz")))),
            SAMPLE_NAMES
        );
    }
}

#[test]
fn unknown_format_or_algo_rejected() {
    let (tmp, _proj) = sample();
    for args in [["-f", "rar"], ["-a", "lz4"]] {
        let o = zc(tmp.path(), &["proj", "-y", args[0], args[1]], None);
        assert!(!o.status.success());
        assert!(stderr(&o).contains("invalid value"), "{}", stderr(&o));
    }
}

// ───────────────────────── 压缩等级 ─────────────────────────

#[test]
fn level_out_of_range_rejected_and_nothing_written() {
    let (tmp, proj) = sample();
    let cases = [
        (&["-a", "deflate", "-l", "0"][..], "deflate 的压缩等级范围是 1-9"),
        (&["-a", "deflate", "-l", "10"], "deflate 的压缩等级范围是 1-9"),
        (&["-a", "bzip2", "-l", "0"], "bzip2 的压缩等级范围是 1-9"),
        (&["-a", "xz", "-l", "10"], "xz 的压缩等级范围是 0-9"),
        (&["-a", "zstd", "-l", "23"], "zstd 的压缩等级范围是 1-22"),
        (&["-a", "zstd", "-l", "0"], "zstd 的压缩等级范围是 1-22"),
        (&["-a", "store", "-l", "1"], "store 不压缩"),
    ];
    for (extra, msg) in cases {
        let mut args = vec!["proj", "-y", "-o", "bad"];
        args.extend_from_slice(extra);
        assert_fail(&zc(tmp.path(), &args, None), msg);
    }
    assert!(!tmp.path().join("bad.zip").exists());
    assert!(!proj.join("proj.zip").exists());
}

#[test]
fn level_boundaries_accepted() {
    let (tmp, _proj) = sample();
    let cases = [
        ("deflate", "1"),
        ("deflate", "9"),
        ("bzip2", "1"),
        ("bzip2", "9"),
        ("xz", "0"),
        ("xz", "9"),
        ("zstd", "1"),
        ("zstd", "22"),
    ];
    for (a, l) in cases {
        for f in ["zip", "tar"] {
            let o = zc(tmp.path(), &["proj", "-y", "-f", f, "-a", a, "-l", l, "-o", "lv"], None);
            assert_ok(&o);
        }
    }
}

#[test]
fn higher_level_is_not_larger() {
    let (tmp, _proj) = sample();
    for (f, a, lo, hi, ext) in [
        ("tar", "deflate", "1", "9", "tar.gz"),
        ("tar", "zstd", "1", "19", "tar.zst"),
        ("zip", "xz", "0", "9", "zip"),
    ] {
        assert_ok(&zc(
            tmp.path(),
            &["proj", "-y", "-f", f, "-a", a, "-l", lo, "-o", "lo"],
            None,
        ));
        assert_ok(&zc(
            tmp.path(),
            &["proj", "-y", "-f", f, "-a", a, "-l", hi, "-o", "hi"],
            None,
        ));
        let size = |n: &str| fs::metadata(tmp.path().join(format!("{n}.{ext}"))).unwrap().len();
        assert!(
            size("hi") <= size("lo"),
            "{f}/{a}: -l {hi} ({}) > -l {lo} ({})",
            size("hi"),
            size("lo")
        );
    }
}

#[test]
fn compression_actually_shrinks_compressible_data() {
    let (tmp, _proj) = sample();
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-a", "store", "-o", "s"], None));
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-a", "deflate", "-o", "d"], None));
    let s = fs::metadata(tmp.path().join("s.zip")).unwrap().len();
    let d = fs::metadata(tmp.path().join("d.zip")).unwrap().len();
    assert!(d * 5 < s, "deflate {d} 相比 store {s} 没有明显压缩");
}

// ───────────────────────── 输出路径 ─────────────────────────

#[test]
fn default_name_is_dir_name_in_cwd() {
    let (tmp, _proj) = sample();
    let o = zc(tmp.path(), &["proj", "-y", "-f", "tar", "-a", "xz"], None);
    assert_ok(&o);
    assert!(tmp.path().join("proj.tar.xz").is_file());
    assert!(stderr(&o).contains("已打包 5 个文件 → proj.tar.xz"), "{}", stderr(&o));
}

#[test]
fn dot_dir_uses_real_dir_name() {
    let (_tmp, proj) = sample();
    assert_ok(&zc(&proj, &[".", "-y"], None));
    assert!(
        names(&read_archive(&proj.join("proj.zip")))
            .iter()
            .all(|n| n.starts_with("proj/"))
    );
}

#[test]
fn output_extension_appended_or_kept() {
    let (tmp, _proj) = sample();
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-f", "tar", "-o", "a"], None));
    assert!(tmp.path().join("a.tar.gz").is_file());
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-f", "tar", "-o", "b.tar.gz"], None));
    assert!(tmp.path().join("b.tar.gz").is_file());
    assert!(!tmp.path().join("b.tar.gz.tar.gz").exists());
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-o", "c.zip"], None));
    assert!(tmp.path().join("c.zip").is_file());
}

#[test]
fn output_into_subdirectory() {
    let (tmp, _proj) = sample();
    fs::create_dir(tmp.path().join("dist")).unwrap();
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-o", "dist/x"], None));
    assert!(tmp.path().join("dist/x.zip").is_file());
}

#[test]
fn output_inside_source_is_not_packed_into_itself() {
    let (_tmp, proj) = sample();
    assert_ok(&zc(&proj, &["-y"], None));
    let first = read_archive(&proj.join("proj.zip"));
    // 再打一次：上一次的 proj.zip 正好是输出目标，必须被跳过
    assert_ok(&zc(&proj, &["-y"], None));
    let second = read_archive(&proj.join("proj.zip"));
    assert_eq!(names(&first), names(&second));
    assert!(!second.contains_key("proj/proj.zip"));
}

#[test]
fn other_archives_in_source_are_packed() {
    // 只有当前输出文件被跳过，别的旧包仍算普通文件
    let (_tmp, proj) = sample();
    assert_ok(&zc(&proj, &["-y", "-o", "old"], None));
    assert_ok(&zc(&proj, &["-y"], None));
    assert!(read_archive(&proj.join("proj.zip")).contains_key("proj/old.zip"));
}

#[test]
fn existing_output_is_overwritten() {
    let (tmp, _proj) = sample();
    fs::write(tmp.path().join("proj.zip"), "garbage").unwrap();
    assert_ok(&zc(tmp.path(), &["proj", "-y"], None));
    assert_eq!(names(&read_archive(&tmp.path().join("proj.zip"))), SAMPLE_NAMES);
}

// ───────────────────────── .gitignore ─────────────────────────

#[test]
fn root_gitignore_and_git_dir_excluded() {
    let (_tmp, proj) = sample();
    assert_ok(&zc(&proj, &["-y"], None));
    let e = read_archive(&proj.join("proj.zip"));
    assert!(!e.contains_key("proj/secret.txt"));
    assert!(e.keys().all(|k| !k.contains(".git/")));
    assert!(e.contains_key("proj/.gitignore"));
}

#[test]
fn nested_gitignore_anchoring_and_negation() {
    let (_tmp, proj) = project(&[
        (".gitignore", "*.tmp\n/build/\n"),
        ("a/.gitignore", "local.txt\n"),
        ("a/b/.gitignore", "!keep.tmp\n"),
        ("x.tmp", "1"),
        ("build/o", "1"),
        ("a/build/o", "1"),
        ("local.txt", "1"),
        ("a/local.txt", "1"),
        ("a/b/local.txt", "1"),
        ("a/b/c/y.tmp", "1"),
        ("a/b/keep.tmp", "1"),
        ("a/ok.rs", "1"),
    ]);
    assert_ok(&zc(&proj, &["-y"], None));
    assert_eq!(
        names(&read_archive(&proj.join("proj.zip"))),
        [
            "proj/.gitignore",
            "proj/a/.gitignore",
            "proj/a/b/.gitignore",
            "proj/a/b/keep.tmp",
            "proj/a/build/o",
            "proj/a/ok.rs",
            "proj/local.txt",
        ]
    );
}

#[test]
fn parent_gitignore_is_not_consulted() {
    let (tmp, proj) = project(&[(".gitignore", "*.tmp\n"), ("a/.gitignore", ""), ("a/y.tmp", "1")]);
    assert_ok(&zc(tmp.path(), &[proj.join("a").to_str().unwrap(), "-y"], None));
    assert!(read_archive(&tmp.path().join("a.zip")).contains_key("a/y.tmp"));
}

#[test]
fn works_without_git_repo_and_ignores_git_info_exclude() {
    let (_tmp, proj) = project(&[(".gitignore", ""), (".git/info/exclude", "a.txt\n"), ("a.txt", "1")]);
    assert_ok(&zc(&proj, &["-y"], None));
    assert!(read_archive(&proj.join("proj.zip")).contains_key("proj/a.txt"));
}

#[test]
fn hidden_files_included_unless_ignored() {
    let (_tmp, proj) = project(&[
        (".gitignore", ".cache/\n"),
        (".github/ci.yml", "1"),
        (".cache/x", "1"),
        (".editorconfig", "1"),
    ]);
    assert_ok(&zc(&proj, &["-y"], None));
    let e = read_archive(&proj.join("proj.zip"));
    assert!(e.contains_key("proj/.github/ci.yml"));
    assert!(e.contains_key("proj/.editorconfig"));
    assert!(!e.contains_key("proj/.cache/x"));
}

#[test]
fn empty_dirs_are_not_packed() {
    let (_tmp, proj) = project(&[(".gitignore", ""), ("a.txt", "1")]);
    fs::create_dir_all(proj.join("empty/inner")).unwrap();
    assert_ok(&zc(&proj, &["-y"], None));
    assert_eq!(
        names(&read_archive(&proj.join("proj.zip"))),
        ["proj/.gitignore", "proj/a.txt"]
    );
}

// ───────────────────────── 缺少 .gitignore 的确认 ─────────────────────────

#[test]
fn missing_gitignore_prompts_and_declines() {
    for answer in [Some("n\n"), Some("\n"), Some("no\n"), Some("whatever\n"), None] {
        let (tmp, proj) = project(&[("a.txt", "1")]);
        let o = zc(tmp.path(), &["proj"], answer);
        assert_cancelled(&o);
        assert!(stderr(&o).contains("未找到 .gitignore"), "{}", stderr(&o));
        assert!(!tmp.path().join("proj.zip").exists(), "回答 {answer:?} 不应生成文件");
        drop(proj);
    }
}

#[test]
fn missing_gitignore_prompts_and_accepts() {
    for answer in ["y\n", "Y\n", "yes\n", " YES \r\n"] {
        let (tmp, _proj) = project(&[("a.txt", "1"), ("b/c.txt", "2")]);
        let o = zc(tmp.path(), &["proj"], Some(answer));
        assert_ok(&o);
        assert_eq!(
            names(&read_archive(&tmp.path().join("proj.zip"))),
            ["proj/a.txt", "proj/b/c.txt"],
            "回答 {answer:?}"
        );
    }
}

#[test]
fn missing_gitignore_decline_then_exclude_common() {
    for second in [
        "y
", "e
", "YES
",
    ] {
        let (tmp, _proj) = project(&[
            ("a.rs", "1"),
            ("node_modules/x.js", "1"),
            ("sub/target/o", "1"),
            (".env", "1"),
        ]);
        let o = zc(
            tmp.path(),
            &["proj"],
            Some(&format!(
                "n
{second}"
            )),
        );
        assert_ok(&o);
        let out = stderr(&o);
        assert!(
            out.contains("是否排除常见忽略项") && out.contains("已排除以下常见忽略项"),
            "{out}"
        );
        assert!(!out.contains("仍要继续打包吗"), "不应再问第三次: {out}");
        assert_eq!(
            names(&read_archive(&tmp.path().join("proj.zip"))),
            ["proj/a.rs"],
            "回答 n + {second:?}"
        );
    }
}

#[test]
fn missing_gitignore_decline_twice_exits() {
    for input in [
        "n
n
", "n

", "
",
    ] {
        let (tmp, _proj) = project(&[("a.rs", "1"), (".env", "1")]);
        let o = zc(tmp.path(), &["proj"], Some(input));
        assert_cancelled(&o);
        assert!(stderr(&o).contains("是否排除常见忽略项"), "{}", stderr(&o));
        assert!(!tmp.path().join("proj.zip").exists(), "输入 {input:?} 不应生成文件");
    }
}

#[test]
fn missing_gitignore_exclude_everything_errors() {
    let (tmp, _proj) = project(&[(".env", "1"), ("x.log", "1")]);
    assert_fail(
        &zc(
            tmp.path(),
            &["proj"],
            Some(
                "n
y
",
            ),
        ),
        "排除后没有可打包的文件",
    );
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn yes_flag_skips_missing_gitignore_prompt() {
    let (tmp, _proj) = project(&[("a.txt", "1")]);
    let o = zc(tmp.path(), &["proj", "-y"], None);
    assert_ok(&o);
    assert!(!stderr(&o).contains("未找到 .gitignore"));
    assert!(tmp.path().join("proj.zip").is_file());
}

#[test]
fn gitignore_only_in_subdir_still_prompts() {
    let (tmp, _proj) = project(&[("sub/.gitignore", ""), ("a.txt", "1")]);
    let o = zc(tmp.path(), &["proj"], None);
    assert!(stderr(&o).contains("未找到 .gitignore"));
}

// ───────────────────────── 常见应忽略项提醒 ─────────────────────────

#[test]
fn common_ignores_listed_with_counts_and_declined() {
    let (tmp, _proj) = project(&[
        (".gitignore", "\n"),
        ("node_modules/a.js", "1"),
        ("node_modules/x/b.js", "1"),
        (".env", "K=1"),
        ("target/debug/out", "1"),
        ("src/main.rs", "1"),
    ]);
    let o = zc(tmp.path(), &["proj"], Some("n\n"));
    assert_cancelled(&o);
    let out = stderr(&o);
    assert!(out.contains("node_modules/ (2 个文件)"), "{out}");
    assert!(out.contains(".env (1 个文件)"), "{out}");
    assert!(out.contains("target/ (1 个文件)"), "{out}");
    assert!(out.contains("仍要继续打包吗"), "{out}");
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn common_ignores_accepted_packs_them() {
    let (tmp, _proj) = project(&[(".gitignore", ""), ("node_modules/a.js", "1"), ("a.rs", "1")]);
    let o = zc(tmp.path(), &["proj"], Some("y\n"));
    assert_ok(&o);
    assert!(read_archive(&tmp.path().join("proj.zip")).contains_key("proj/node_modules/a.js"));
}

#[test]
fn common_ignores_exclude_option_drops_them() {
    for answer in [
        "e
", "E
", "exclude
",
    ] {
        let (tmp, _proj) = project(&[
            (".gitignore", ""),
            ("node_modules/a.js", "1"),
            ("web/node_modules/b.js", "1"),
            ("app.log", "1"),
            ("a.rs", "1"),
        ]);
        let o = zc(tmp.path(), &["proj"], Some(answer));
        assert_ok(&o);
        assert!(stderr(&o).contains("已打包 2 个文件"), "{}", stderr(&o));
        assert_eq!(
            names(&read_archive(&tmp.path().join("proj.zip"))),
            ["proj/.gitignore", "proj/a.rs"],
            "回答 {answer:?}"
        );
    }
}

#[test]
fn common_ignores_exclude_everything_errors() {
    let (tmp, _proj) = project(&[(".env", "1")]);
    // 第一问（无 .gitignore）回 y，第二问回 e
    let o = zc(
        tmp.path(),
        &["proj"],
        Some(
            "y
e
",
        ),
    );
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("排除后没有可打包的文件"));
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn no_warning_when_gitignore_covers_common_items() {
    let (tmp, _proj) = project(&[
        (".gitignore", "node_modules/\n.env\n"),
        ("node_modules/a.js", "1"),
        (".env", "1"),
        ("a.rs", "1"),
    ]);
    let o = zc(tmp.path(), &["proj"], None); // 无 -y、无输入：若有任何提示就会取消
    assert_ok(&o);
    assert!(!stderr(&o).contains('⚠'), "{}", stderr(&o));
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/a.rs"]
    );
}

#[test]
fn no_gitignore_and_common_items_asks_twice() {
    let (tmp, _proj) = project(&[(".env", "1"), ("a.rs", "1")]);
    // 第一问回 y，第二问回 n
    let o = zc(tmp.path(), &["proj"], Some("y\nn\n"));
    assert_cancelled(&o);
    let out = stderr(&o);
    assert!(
        out.contains("未找到 .gitignore") && out.contains("仍要继续打包吗"),
        "{out}"
    );
    assert!(!tmp.path().join("proj.zip").exists());
    // 两问都回 y
    assert_ok(&zc(tmp.path(), &["proj"], Some("y\ny\n")));
    assert!(read_archive(&tmp.path().join("proj.zip")).contains_key("proj/.env"));
}

#[test]
fn yes_flag_shows_warning_but_continues() {
    let (tmp, _proj) = project(&[(".gitignore", ""), ("dist/app.js", "1")]);
    let o = zc(tmp.path(), &["proj", "-y"], None);
    assert_ok(&o);
    assert!(stderr(&o).contains("dist/ (1 个文件)"));
    assert!(!stderr(&o).contains("仍要继续打包吗"));
    assert!(tmp.path().join("proj.zip").is_file());
}

#[test]
fn excluded_items_are_not_warned_about() {
    let (tmp, _proj) = project(&[(".gitignore", ""), ("node_modules/a.js", "1"), ("a.rs", "1")]);
    let o = zc(tmp.path(), &["proj", "-e", "node_modules"], None);
    assert_ok(&o);
    assert!(!stderr(&o).contains('⚠'));
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/a.rs"]
    );
}

// ───────────────────────── 大体积警告 ─────────────────────────

/// 带一个 101 MB 全零文件 data/huge.img 的项目
fn large_fixture() -> (TempDir, PathBuf) {
    let (tmp, proj) = project(&[(".gitignore", ""), ("a.rs", "1")]);
    fs::create_dir(proj.join("data")).unwrap();
    File::create(proj.join("data/huge.img"))
        .unwrap()
        .set_len(101 * 1024 * 1024)
        .unwrap();
    (tmp, proj)
}

#[test]
fn large_file_warns_and_declines() {
    let (tmp, _proj) = large_fixture();
    let o = zc(tmp.path(), &["proj"], None);
    assert_cancelled(&o);
    // 无输入（EOF）且 stdin 不是终端：提示使用 -y
    assert!(stderr(&o).contains("-y"), "{}", stderr(&o));
    assert!(stderr(&o).contains("以下项体积超过 100.0 MB"), "{}", stderr(&o));
    assert!(stderr(&o).contains("data/huge.img (101.0 MB)"), "{}", stderr(&o));
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn large_items_exclude_option_drops_them() {
    let (tmp, proj) = large_fixture();
    // bulk/deep 下的小文件合计超过 100 MB → 整个文件夹作为一项
    fs::create_dir_all(proj.join("bulk/deep")).unwrap();
    for i in 0..3 {
        File::create(proj.join(format!("bulk/deep/{i}.bin")))
            .unwrap()
            .set_len(40 * 1024 * 1024)
            .unwrap();
    }
    let o = zc(tmp.path(), &["proj", "-a", "store"], Some("e\n"));
    assert_ok(&o);
    let out = stderr(&o);
    assert!(
        out.contains("data/huge.img (101.0 MB)") && out.contains("bulk/deep/ (120.0 MB)"),
        "{out}"
    );
    assert!(out.contains("[e] 排除以上项后打包"), "{out}");
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/a.rs"]
    );
}

#[test]
fn large_items_exclude_everything_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("proj");
    fs::create_dir(&proj).unwrap();
    File::create(proj.join("huge.img"))
        .unwrap()
        .set_len(101 * 1024 * 1024)
        .unwrap();
    // 无 .gitignore：先确认打包全部，再在大体积提示里选 e
    let o = zc(tmp.path(), &["proj"], Some("y\ne\n"));
    assert_fail(&o, "排除后没有可打包的文件");
}

#[test]
fn large_file_accepted_with_yes() {
    let (tmp, _proj) = large_fixture();
    let o = zc(tmp.path(), &["proj", "-a", "zstd", "-y"], None);
    assert_ok(&o);
    assert!(stderr(&o).contains("data/huge.img"));
    assert!(tmp.path().join("proj.zip").is_file());
}

#[test]
fn large_file_excluded_is_not_warned() {
    let (tmp, _proj) = large_fixture();
    let o = zc(tmp.path(), &["proj", "-e", "data/"], None);
    assert_ok(&o);
    assert!(!stderr(&o).contains("体积超过"));
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/a.rs"]
    );
}

// ───────────────────────── --exclude ─────────────────────────

fn exclude_fixture() -> (TempDir, PathBuf) {
    project(&[
        (".gitignore", ""),
        ("logs/a.txt", "1"),
        ("src/logs/b.txt", "1"),
        ("src/gen/g.rs", "1"),
        ("src/main.rs", "1"),
        ("src/old.bak", "1"),
        ("docs/README.md", "1"),
        ("docs/notes.md", "1"),
    ])
}

fn pack_with(args: &[&str]) -> Vec<String> {
    let (tmp, _proj) = exclude_fixture();
    let mut a = vec!["proj", "-y"];
    a.extend_from_slice(args);
    assert_ok(&zc(tmp.path(), &a, None));
    read_archive(&tmp.path().join("proj.zip"))
        .into_keys()
        .map(|k| k.trim_start_matches("proj/").to_string())
        .filter(|k| k != ".gitignore")
        .collect()
}

#[test]
fn exclude_by_name_matches_any_depth() {
    assert_eq!(
        pack_with(&["-e", "logs"]),
        [
            "docs/README.md",
            "docs/notes.md",
            "src/gen/g.rs",
            "src/main.rs",
            "src/old.bak"
        ]
    );
}

#[test]
fn exclude_anchored_matches_root_only() {
    assert_eq!(
        pack_with(&["-e", "/logs"]),
        [
            "docs/README.md",
            "docs/notes.md",
            "src/gen/g.rs",
            "src/logs/b.txt",
            "src/main.rs",
            "src/old.bak"
        ]
    );
}

#[test]
fn exclude_glob_path_file_and_backslash() {
    assert_eq!(
        pack_with(&["-e", "*.bak", "-e", "src\\gen", "-e", "docs/notes.md"]),
        ["docs/README.md", "logs/a.txt", "src/logs/b.txt", "src/main.rs"]
    );
}

#[test]
fn exclude_comma_separated_and_long_flag() {
    assert_eq!(
        pack_with(&["--exclude", "logs,docs/,*.bak"]),
        ["src/gen/g.rs", "src/main.rs"]
    );
    assert_eq!(
        pack_with(&["--exclude=logs, docs/ ,*.bak"]),
        ["src/gen/g.rs", "src/main.rs"]
    );
}

#[test]
fn exclude_dir_only_pattern_keeps_same_named_file() {
    let (tmp, _proj) = project(&[(".gitignore", ""), ("cache/x", "1"), ("src/cache", "file")]);
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-e", "cache/"], None));
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/src/cache"]
    );
}

#[test]
fn exclude_cannot_reinclude_gitignored() {
    // -e 只做额外排除；!pattern 不会把 .gitignore 排除的文件拉回来
    let (tmp, _proj) = project(&[(".gitignore", "secret\n"), ("secret", "1"), ("a", "1")]);
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-e", "!secret"], None));
    assert!(!read_archive(&tmp.path().join("proj.zip")).contains_key("proj/secret"));
}

#[test]
fn exclude_everything_errors() {
    let (tmp, _proj) = exclude_fixture();
    assert_fail(&zc(tmp.path(), &["proj", "-y", "-e", "*"], None), "没有可打包的文件");
    assert!(!tmp.path().join("proj.zip").exists());
}

// ───────────────────────── 错误处理 ─────────────────────────

#[test]
fn nonexistent_dir_errors() {
    let tmp = tempfile::tempdir().unwrap();
    assert_fail(&zc(tmp.path(), &["nope", "-y"], None), "nope");
}

#[test]
fn file_instead_of_dir_errors() {
    let (tmp, _proj) = project(&[("a.txt", "1")]);
    assert_fail(&zc(tmp.path(), &["proj/a.txt", "-y"], None), "不是目录");
}

#[test]
fn everything_ignored_errors() {
    let (tmp, _proj) = project(&[(".gitignore", "*\n"), ("a.txt", "1")]);
    assert_fail(&zc(tmp.path(), &["proj", "-y"], None), "没有可打包的文件");
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn help_and_version() {
    let tmp = tempfile::tempdir().unwrap();
    let long = zc(tmp.path(), &["--help"], None);
    assert_ok(&long);
    let text = stdout(&long);
    for flag in [
        "--format",
        "--algo",
        "--level",
        "--output",
        "--exclude",
        "--dry-run",
        "--yes",
        "--help",
        "--version",
    ] {
        assert!(text.contains(flag), "help 缺少 {flag}");
    }
    for section in [
        "用法: zc",
        "示例:",
        "压缩等级",
        "筛选规则",
        "ZC_HOME",
        "退出码",
        "zstd",
        "tar.zst",
    ] {
        assert!(text.contains(section), "--help 缺少 {section:?}:\n{text}");
    }
    assert!(!text.contains("zc.exe"), "用法里应显示 zc 而非 zc.exe");

    let short = zc(tmp.path(), &["-h"], None);
    assert_ok(&short);
    assert!(stdout(&short).len() < text.len(), "-h 应比 --help 简短");
    assert!(stdout(&short).contains("--help"), "-h 应提示 --help");

    let o = zc(tmp.path(), &["-V"], None);
    assert_ok(&o);
    assert!(stdout(&o).starts_with("zc "));
}

#[test]
fn usage_error_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [&["--bogus"][..], &["-l", "abc"], &["-f", "rar"]] {
        let o = zc(tmp.path(), args, None);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", stderr(&o));
    }
}

#[test]
fn negative_level_reports_range() {
    let (tmp, _proj) = sample();
    assert_fail(
        &zc(tmp.path(), &["proj", "-y", "-a", "xz", "-l", "-1"], None),
        "xz 的压缩等级范围是 0-9",
    );
}

// ───────────────────────── 覆盖与原子写入 ─────────────────────────

#[test]
fn existing_output_prompts_before_overwrite() {
    let (tmp, _proj) = sample();
    let target = tmp.path().join("proj.zip");
    for answer in [None, Some("n\n")] {
        fs::write(&target, "old").unwrap();
        let o = zc(tmp.path(), &["proj"], answer);
        assert_cancelled(&o);
        assert!(stderr(&o).contains("已存在，是否覆盖"), "{}", stderr(&o));
        assert_eq!(fs::read(&target).unwrap(), b"old", "取消时不得改动已有文件");
        assert_no_temp(tmp.path());
    }
    assert_ok(&zc(tmp.path(), &["proj"], Some("y\n")));
    assert_eq!(names(&read_archive(&target)), SAMPLE_NAMES);
}

#[test]
fn no_temp_files_left_after_success() {
    let (tmp, _proj) = sample();
    for f in ["zip", "tar"] {
        assert_ok(&zc(tmp.path(), &["proj", "-y", "-f", f], None));
    }
    assert_no_temp(tmp.path());
}

#[test]
fn output_to_existing_directory_uses_default_name() {
    let (tmp, _proj) = sample();
    fs::create_dir(tmp.path().join("dist")).unwrap();
    assert_ok(&zc(
        tmp.path(),
        &["proj", "-y", "-f", "tar", "-a", "zstd", "-o", "dist"],
        None,
    ));
    assert!(tmp.path().join("dist/proj.tar.zst").is_file());
    assert_ok(&zc(tmp.path(), &["proj", "-y", "-o", "dist/"], None));
    assert!(tmp.path().join("dist/proj.zip").is_file());
}

#[test]
fn output_into_missing_directory_reports_it() {
    let (tmp, _proj) = sample();
    assert_fail(&zc(tmp.path(), &["proj", "-y", "-o", "nope/x"], None), "nope");
}

// ───────────────────────── 元数据 ─────────────────────────

#[test]
fn zip_entries_keep_modification_time() {
    let (tmp, proj) = sample();
    // 2020-06-15 12:34:56 UTC；zip 存本地时间，只比较日期避免时区干扰
    let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_592_224_496);
    File::options()
        .write(true)
        .open(proj.join("src/main.rs"))
        .unwrap()
        .set_modified(t)
        .unwrap();
    assert_ok(&zc(tmp.path(), &["proj", "-y"], None));
    let mut z = zip::ZipArchive::new(File::open(tmp.path().join("proj.zip")).unwrap()).unwrap();
    let e = z.by_name("proj/src/main.rs").unwrap();
    let d = e.last_modified().unwrap();
    assert_eq!((d.year(), d.month()), (2020, 6));
    assert!((14..=16).contains(&d.day()), "{d:?}");
}

#[cfg(unix)]
#[test]
fn zip_entries_keep_unix_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, proj) = sample();
    fs::write(proj.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(proj.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_ok(&zc(tmp.path(), &["proj", "-y"], None));
    let mut z = zip::ZipArchive::new(File::open(tmp.path().join("proj.zip")).unwrap()).unwrap();
    assert_eq!(z.by_name("proj/run.sh").unwrap().unix_mode().unwrap() & 0o777, 0o755);
}

// ───────────────────────── --dry-run ─────────────────────────

#[test]
fn dry_run_lists_files_and_writes_nothing() {
    let (tmp, _proj) = sample();
    let o = zc(tmp.path(), &["proj", "-n"], None);
    assert_ok(&o);
    // stdout 只有文件列表（首次运行的配置提示等都在 stderr），便于管道处理
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            ".gitignore",
            "big.txt",
            "src/deep/a/b/c.txt",
            "src/main.rs",
            "中文 目录/文件 名.txt"
        ]
    );
    assert!(stderr(&o).contains("共 5 个文件"), "{}", stderr(&o));
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn dry_run_shows_warnings_without_prompting() {
    let (tmp, _proj) = project(&[("node_modules/a.js", "1"), ("a.rs", "1")]);
    // 无 .gitignore、有常见忽略项，但 -n 不提问也不取消
    let o = zc(tmp.path(), &["proj", "-n", "-e", "*.md"], None);
    assert_ok(&o);
    let out = stderr(&o);
    assert!(out.contains("node_modules/ (1 个文件)"), "{out}");
    assert!(
        !out.contains("仍要继续打包吗") && !out.contains("未找到 .gitignore"),
        "{out}"
    );
    assert_eq!(stdout(&o).lines().collect::<Vec<_>>(), ["a.rs", "node_modules/a.js"]);
    assert!(!tmp.path().join("proj.zip").exists());
}

#[test]
fn dry_run_does_not_touch_existing_output() {
    let (tmp, _proj) = sample();
    fs::write(tmp.path().join("proj.zip"), "old").unwrap();
    assert_ok(&zc(tmp.path(), &["proj", "-n"], None));
    assert_eq!(fs::read(tmp.path().join("proj.zip")).unwrap(), b"old");
}

// ───────────────────────── 配置文件 ~/.zc/ignore ─────────────────────────

#[test]
fn config_generated_on_first_run_and_kept() {
    let home = tempfile::tempdir().unwrap();
    let cfg = home.path().join("zc").join("ignore");
    let (tmp, _proj) = project(&[(".gitignore", ""), ("a.rs", "1")]);
    let o = zc_home(tmp.path(), &home.path().join("zc"), &["proj", "-y"], None);
    assert_ok(&o);
    assert!(stderr(&o).contains("已生成配置文件"), "{}", stderr(&o));
    let text = fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("node_modules/") && text.contains("target/"));
    // 已存在则不覆盖、不再提示
    fs::write(
        &cfg, "custom/
",
    )
    .unwrap();
    let o = zc_home(tmp.path(), &home.path().join("zc"), &["proj", "-y", "-o", "b"], None);
    assert!(!stderr(&o).contains("已生成配置文件"));
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "custom/
"
    );
}

#[test]
fn config_rules_replace_builtin_list() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("ignore"),
        "# 只关心这些
secrets/
*.bak
",
    )
    .unwrap();
    let (tmp, _proj) = project(&[
        (".gitignore", ""),
        ("node_modules/a.js", "1"), // 内置规则，但已从配置中删掉
        ("secrets/k", "1"),
        ("x.bak", "1"),
        ("a.rs", "1"),
    ]);
    let o = zc_home(
        tmp.path(),
        home.path(),
        &["proj"],
        Some(
            "e
",
        ),
    );
    assert_ok(&o);
    let out = stderr(&o);
    assert!(
        out.contains("secrets/ (1 个文件)") && out.contains("*.bak (1 个文件)"),
        "{out}"
    );
    assert!(!out.contains("node_modules/"), "{out}");
    assert_eq!(
        names(&read_archive(&tmp.path().join("proj.zip"))),
        ["proj/.gitignore", "proj/a.rs", "proj/node_modules/a.js"]
    );
}

#[test]
fn empty_config_disables_warnings() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("ignore"),
        "# 全部关闭
",
    )
    .unwrap();
    let (tmp, _proj) = project(&[(".gitignore", ""), ("node_modules/a.js", "1")]);
    let o = zc_home(tmp.path(), home.path(), &["proj"], None);
    assert_ok(&o);
    assert!(!stderr(&o).contains('⚠'), "{}", stderr(&o));
    assert!(tmp.path().join("proj.zip").is_file());
}

// ───────────────────────── 进度条与中断清理 ─────────────────────────

#[test]
fn progress_bar_hidden_when_not_a_terminal() {
    let (tmp, _proj) = sample();
    let o = zc(tmp.path(), &["proj", "-y", "-f", "tar", "-a", "xz"], None);
    assert_ok(&o);
    let err = stderr(&o);
    assert!(
        !err.contains("打包中") && !err.contains('\r') && !err.contains('\x1b'),
        "管道中不应绘制进度条: {err:?}"
    );
}

#[test]
fn leftover_temp_archives_are_not_packed_or_warned() {
    let (tmp, proj) = sample();
    fs::write(proj.join(".zc-AbC123.tmp"), "half written").unwrap();
    let o = zc(tmp.path(), &["proj"], None); // 无 -y 无输入：若被 *.tmp 规则提醒就会取消
    assert_ok(&o);
    assert_eq!(names(&read_archive(&tmp.path().join("proj.zip"))), SAMPLE_NAMES);
}

#[cfg(unix)]
#[test]
fn sigint_during_write_removes_temp_file() {
    use std::time::{Duration, Instant};

    let (tmp, proj) = project(&[(".gitignore", "")]);
    // 64 MB 伪随机数据 + xz -l 9：压缩足够慢，能在写入途中发出信号
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let data: Vec<u8> = (0..64 * 1024 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 56) as u8
        })
        .collect();
    fs::write(proj.join("noise.bin"), data).unwrap();

    let home = tempfile::tempdir().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_zc"))
        .args(["proj", "-y", "-f", "tar", "-a", "xz", "-l", "9"])
        .env("ZC_HOME", home.path())
        .current_dir(tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let temp_exists = || {
        fs::read_dir(tmp.path())
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".zc-"))
    };
    let start = Instant::now();
    while !temp_exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "临时文件迟迟没有出现");
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(130), "stderr:\n{}", stderr(&o));
    assert!(stderr(&o).contains("已中断"), "{}", stderr(&o));
    assert_no_temp(tmp.path());
    assert!(!tmp.path().join("proj.tar.xz").exists());
}
