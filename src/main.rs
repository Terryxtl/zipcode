//! zc —— 尊重 .gitignore 的项目打包压缩工具。

mod archive;
mod cli;
mod config;
mod interrupt;
mod scan;
mod ui;

use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;

use crate::archive::{Job, ext, output_path, resolve_level, write_atomic};
use crate::cli::Cli;
use crate::scan::{FileEntry, LARGE, collect, common_hits, common_matcher, is_common, is_large, large_items, rel_str};
use crate::ui::{Cancelled, Choice, ask, confirm, human, progress_bar};

/// 退出码：运行出错
const EXIT_ERROR: u8 = 1;
/// 退出码：用户取消（clap 的参数错误使用 2）
const EXIT_CANCELLED: u8 = 3;

const ASK_CONTINUE: &str = "仍要继续打包吗？ [y] 全部打包 / [e] 排除以上项后打包 / [N] 取消: ";

fn main() -> ExitCode {
    let cli = Cli::parse();
    interrupt::install();
    let Err(e) = run(&cli) else {
        return ExitCode::SUCCESS;
    };
    if let Some(c) = e.downcast_ref::<Cancelled>() {
        eprintln!("{c}");
        if c.eof && !io::stdin().is_terminal() {
            eprintln!("提示: 标准输入不是终端，无法交互确认；可加 -y 跳过确认，或 -n 仅预览");
        }
        ExitCode::from(EXIT_CANCELLED)
    } else {
        eprintln!("错误: {e:#}");
        ExitCode::from(EXIT_ERROR)
    }
}

fn cancelled() -> anyhow::Error {
    Cancelled { eof: false }.into()
}

fn run(cli: &Cli) -> Result<()> {
    // 先做不涉及文件系统写入的校验，参数有误时不生成配置、不碰输出
    let level = resolve_level(cli.algo, cli.level)?;
    let dir = fs::canonicalize(&cli.dir).with_context(|| format!("无法访问 {}", cli.dir.display()))?;
    ensure!(dir.is_dir(), "{} 不是目录", cli.dir.display());
    let name = dir
        .file_name()
        .map_or_else(|| "archive".to_owned(), |s| s.to_string_lossy().into_owned());

    let output = output_path(cli.output.as_deref(), &name, ext(cli.format, cli.algo));
    let out_abs = absolute_output(&output)?;
    let rules = config::load()?;

    // dry-run 与 -y 都不提问；dry-run 也不写入
    let interactive = !cli.yes && !cli.dry_run;

    // 没有 .gitignore 且不想全部打包时，可退而只排除常见忽略项
    let mut exclude_common = false;
    if interactive && !dir.join(".gitignore").is_file() && !confirm("未找到 .gitignore，将打包全部文件，是否继续？")?
    {
        let prompt = format!(
            "是否排除常见忽略项（{}）后再打包？ [y] 排除后打包 / [N] 退出: ",
            rules.source_label()
        );
        match ask(&prompt)? {
            Choice::Yes | Choice::Exclude => exclude_common = true,
            Choice::No => return Err(cancelled()),
        }
    }

    let scan = collect(&dir, &out_abs, &cli.exclude)?;
    if scan.symlinks > 0 {
        eprintln!("注意: 已跳过 {} 个符号链接（不跟随链接）", scan.symlinks);
    }
    let mut files = scan.files;
    ensure!(!files.is_empty(), "没有可打包的文件（全部被 .gitignore 或 -e 排除）");

    review_common(&dir, &rules.patterns, &mut files, exclude_common, interactive)?;
    review_large(&mut files, interactive)?;

    let total: u64 = files.iter().map(|f| f.size).sum();
    if cli.dry_run {
        for f in &files {
            println!("{}", rel_str(&f.rel));
        }
        eprintln!(
            "共 {} 个文件，合计 {}；将写入 {}（dry run，未写入）",
            files.len(),
            human(total),
            output.display()
        );
        return Ok(());
    }

    if out_abs.is_dir() {
        bail!("输出路径 {} 是一个目录", output.display());
    }
    if out_abs.exists() && !cli.yes && !confirm(&format!("{} 已存在，是否覆盖？", output.display()))? {
        return Err(cancelled());
    }

    let job = Job {
        format: cli.format,
        algo: cli.algo,
        level,
        dir: &dir,
        name: &name,
        files: &files,
        progress: &progress_bar(total),
    };
    let result = write_atomic(&out_abs, &job);
    // 无论成功失败都先清掉进度条，再输出结果或错误
    job.progress.finish_and_clear();
    let size = result?;
    eprintln!(
        "已打包 {} 个文件 → {} ({}，原始 {})",
        files.len(),
        output.display(),
        human(size),
        human(total)
    );
    Ok(())
}

/// 列出未被 .gitignore 排除的常见应忽略项，并按需（`exclude` 或用户选择 e）排除
fn review_common(
    dir: &Path,
    patterns: &[String],
    files: &mut Vec<FileEntry>,
    mut exclude: bool,
    interactive: bool,
) -> Result<()> {
    let common = common_matcher(dir, patterns)?;
    let hits = common_hits(&common, files);
    if !hits.is_empty() {
        eprintln!(
            "{}",
            if exclude {
                "已排除以下常见忽略项："
            } else {
                "以下常见应忽略项未被 .gitignore 排除："
            }
        );
        for (pat, n) in &hits {
            eprintln!("  ⚠ {pat} ({n} 个文件)");
        }
        if !exclude && interactive {
            match ask(ASK_CONTINUE)? {
                Choice::Yes => {}
                Choice::Exclude => exclude = true,
                Choice::No => return Err(cancelled()),
            }
        }
    }
    if exclude {
        files.retain(|f| !is_common(&common, &f.rel));
        ensure!(!files.is_empty(), "排除后没有可打包的文件");
    }
    Ok(())
}

/// 列出体积超过阈值的文件 / 文件夹，并按用户选择排除
fn review_large(files: &mut Vec<FileEntry>, interactive: bool) -> Result<()> {
    let large = large_items(files, LARGE);
    if large.is_empty() {
        return Ok(());
    }
    eprintln!("以下项体积超过 {}：", human(LARGE));
    for (item, size) in &large {
        eprintln!("  ⚠ {item} ({})", human(*size));
    }
    if interactive {
        match ask(ASK_CONTINUE)? {
            Choice::Yes => {}
            Choice::Exclude => {
                files.retain(|f| !is_large(&large, &f.rel));
                ensure!(!files.is_empty(), "排除后没有可打包的文件");
            }
            Choice::No => return Err(cancelled()),
        }
    }
    Ok(())
}

/// 输出文件可能尚不存在：规范化其父目录后再拼接文件名，便于与遍历路径比较
fn absolute_output(output: &Path) -> Result<PathBuf> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file = output
        .file_name()
        .with_context(|| format!("无效的输出文件名 {}", output.display()))?;
    let parent = fs::canonicalize(parent).with_context(|| format!("输出目录 {} 不存在或无法访问", parent.display()))?;
    Ok(parent.join(file))
}
