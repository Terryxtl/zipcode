//! 用户配置：`<配置目录>/ignore` 中的“常见应忽略项”规则。

use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::{Context, Result};

/// 首次运行时写入配置目录的默认内容，也是无法读写配置目录时的兜底规则
pub const DEFAULT_IGNORE_FILE: &str = include_str!("default.ignore");

/// 已加载的常见忽略规则
pub struct Rules {
    pub patterns: Vec<String>,
    /// 规则来源，用于提示；使用内置规则时为 None
    pub source: Option<PathBuf>,
}

impl Rules {
    /// 适合放进提示语的来源描述
    pub fn source_label(&self) -> String {
        self.source
            .as_ref()
            .map_or_else(|| "内置规则".to_owned(), |p| p.display().to_string())
    }
}

/// 配置目录：环境变量 `ZC_HOME`，否则 `~/.zc`
fn config_dir() -> Option<PathBuf> {
    std::env::var_os("ZC_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".zc")))
}

/// 读取 `<配置目录>/ignore`；不存在则写入默认内容。
/// 无法确定或创建配置目录时退回内置默认规则（仅警告，不中断打包）。
pub fn load() -> Result<Rules> {
    let Some(dir) = config_dir() else {
        return Ok(builtin());
    };
    let path = dir.join("ignore");
    match fs::read_to_string(&path) {
        Ok(text) => {
            return Ok(Rules {
                patterns: parse(&text),
                source: Some(path),
            });
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("读取配置 {} 失败", path.display()));
        }
        Err(_) => {}
    }
    match fs::create_dir_all(&dir).and_then(|()| fs::write(&path, DEFAULT_IGNORE_FILE)) {
        Ok(()) => {
            eprintln!("已生成配置文件 {}，可编辑其中的常见忽略规则", path.display());
            Ok(Rules {
                patterns: parse(DEFAULT_IGNORE_FILE),
                source: Some(path),
            })
        }
        Err(e) => {
            eprintln!("警告: 无法创建配置 {}: {e}，使用内置默认规则", path.display());
            Ok(builtin())
        }
    }
}

fn builtin() -> Rules {
    Rules {
        patterns: parse(DEFAULT_IGNORE_FILE),
        source: None,
    }
}

/// 解析 gitignore 风格的文本：去掉空行与注释，`\` 统一为 `/`
pub fn parse(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.replace('\\', "/"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_skips_comments_and_blanks() {
        assert_eq!(parse("# c\n\n  a/  \n*.x\nsrc\\gen\n"), ["a/", "*.x", "src/gen"]);
        let d = parse(DEFAULT_IGNORE_FILE);
        assert!(d.contains(&"target/".to_string()) && d.iter().all(|l| !l.starts_with('#')));
    }
}
