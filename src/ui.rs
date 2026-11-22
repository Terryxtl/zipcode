//! 交互提示与格式化输出。

use std::fmt;
use std::io::{self, BufRead, Write};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

/// 用户取消（拒绝确认或标准输入已关闭），对应退出码 3
#[derive(Debug)]
pub struct Cancelled {
    /// 是否因为读到 EOF（非交互环境）而取消
    pub eof: bool,
}

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("已取消，未生成归档")
    }
}

impl std::error::Error for Cancelled {}

/// 多选提问的回答
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// y / yes
    Yes,
    /// e / exclude
    Exclude,
    /// 其他任何输入（含直接回车）
    No,
}

impl Choice {
    fn parse(answer: &str) -> Self {
        match answer.trim().to_lowercase().as_str() {
            "y" | "yes" => Choice::Yes,
            "e" | "exclude" => Choice::Exclude,
            _ => Choice::No,
        }
    }
}

/// 打印提示并读取一行回答。标准输入已关闭（EOF）或读取失败时返回 `Cancelled`。
pub fn ask(prompt: &str) -> Result<Choice, Cancelled> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => {
            eprintln!();
            Err(Cancelled { eof: true })
        }
        Ok(_) => Ok(Choice::parse(&line)),
    }
}

/// `[y/N]` 确认：仅 y / yes 视为同意
pub fn confirm(msg: &str) -> Result<bool, Cancelled> {
    Ok(ask(&format!("{msg} [y/N] "))? == Choice::Yes)
}

/// 打包进度条（按原始字节计），绘制到 stderr。
/// stderr 不是终端（重定向、管道、CI）或 `TERM=dumb` 时自动隐藏。
pub fn progress_bar(total: u64) -> ProgressBar {
    let style = ProgressStyle::with_template(
        "{spinner:.green} 打包中 [{bar:30.cyan/blue}] {binary_bytes}/{binary_total_bytes} \
         {binary_bytes_per_sec} 剩余 {eta} {wide_msg}",
    )
    .expect("进度条模板有效")
    .progress_chars("=> ");
    let pb = ProgressBar::with_draw_target(Some(total), ProgressDrawTarget::stderr()).with_style(style);
    if !pb.is_hidden() {
        // 单个大文件压缩较慢时，也让动画和速率持续刷新
        pb.enable_steady_tick(Duration::from_millis(120));
    }
    pb
}

/// 人类可读的体积（1024 进制）
pub fn human(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1024), "1.0 KB");
        assert_eq!(human(1536), "1.5 KB");
        assert_eq!(human(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(human(u64::MAX), "16777216.0 TB"); // 最大单位 TB，不会越界
    }

    #[test]
    fn progress_bar_template_is_valid() {
        let pb = progress_bar(100);
        pb.inc(40);
        assert_eq!(pb.position(), 40);
        pb.finish_and_clear();
    }

    #[test]
    fn choice_parsing() {
        for s in ["y", "Y", "yes", " YES \r\n"] {
            assert_eq!(Choice::parse(s), Choice::Yes, "{s:?}");
        }
        for s in ["e", "E", "exclude"] {
            assert_eq!(Choice::parse(s), Choice::Exclude, "{s:?}");
        }
        for s in ["", "n", "no", "whatever"] {
            assert_eq!(Choice::parse(s), Choice::No, "{s:?}");
        }
    }
}
