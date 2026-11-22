//! 命令行定义与帮助文本。

use std::path::PathBuf;

use clap::{ArgAction, Parser, ValueEnum, ValueHint};

const HELP_TEMPLATE: &str = "\
{before-help}{name} {version}
{about-with-newline}
用法: {usage}

{all-args}{after-help}";

const AFTER_HELP: &str = "\
示例:
  zc                         打包当前目录为 <目录名>.zip
  zc ~/proj -f tar -a zstd   打包为 proj.tar.zst
  zc -n                      只列出将要打包的文件

使用 --help 查看完整说明（格式、压缩等级、筛选规则、配置与退出码）。";

const AFTER_LONG_HELP: &str = "\
示例:
  zc                              打包当前目录为 ./<目录名>.zip
  zc ~/proj -f tar -a zstd        打包为 ./proj.tar.zst
  zc . -o dist/ -l 9              最高等级压缩，输出到 dist/<目录名>.zip
  zc -e 'logs,*.bak' -e docs/tmp/ 额外排除日志、备份文件与指定目录
  zc -n -e target/                预览排除 target/ 后会打包哪些文件
  zc -y -f tar -a xz -o release   非交互运行（脚本 / CI），生成 release.tar.xz

格式与扩展名:
  zip + 任意算法   .zip         各条目独立压缩，Windows / macOS 可直接打开
  tar + store      .tar
  tar + deflate    .tar.gz      tar + bzip2  .tar.bz2
  tar + xz         .tar.xz      tar + zstd   .tar.zst
  注意：zip 内使用 bzip2 / xz / zstd 时，部分系统自带的解压工具无法打开。

压缩等级 (-l):
  deflate, bzip2   1-9，默认 6
  xz               0-9，默认 6
  zstd             1-22，默认 3（19 以上内存占用显著增加）
  store            不压缩，不接受 -l

筛选规则（依次生效）:
  1. 遵守目录内各级 .gitignore（含 !取反）；不读取上级目录、全局 gitignore
     与 .git/info/exclude，因此结果不依赖本机 git 配置
  2. 始终排除 .git/、输出文件本身，以及被强制终止时遗留的 .zc-*.tmp 临时归档
  3. 应用 -e/--exclude 指定的额外规则
  4. 常见应忽略项（node_modules/、target/、.env 等）若仍在列表中，列出并询问
  5. 体积 ≥ 100 MB 的文件或文件夹，列出并询问
  空文件夹与符号链接不会被打包。

交互确认:
  以下情况会询问，回答 y 继续、e 排除所列项、其他或直接回车则取消：
  未找到 .gitignore、发现常见应忽略项、发现大体积项、输出文件已存在。
  -y 跳过全部确认；-n 只显示提示而不询问。
  提示、警告与结果摘要均输出到 stderr；stdout 仅用于 -n 的文件列表。

配置:
  常见应忽略项读取自 ~/.zc/ignore（gitignore 语法），首次运行时自动生成，
  可自由增删；清空则关闭该提醒。环境变量 ZC_HOME 可指定其他配置目录。

退出码:
  0    成功（含 --dry-run）
  1    运行出错
  2    命令行参数错误
  3    已取消：用户拒绝确认，或标准输入已关闭（非交互环境请加 -y）
  130  被 Ctrl+C（或 SIGTERM / SIGHUP）中断，未完成的临时归档已删除";

/// 尊重 .gitignore 的项目打包压缩工具
#[derive(Debug, Parser)]
#[command(
    name = "zc",
    bin_name = "zc",
    version,
    about = "尊重 .gitignore 的项目打包压缩工具",
    long_about = "尊重 .gitignore 的项目打包压缩工具。\n\n\
        按目录内的 .gitignore 规则收集文件，打包为 zip 或 tar 归档。打包前会提醒\n\
        未被忽略的常见构建产物 / 依赖目录 / 敏感文件，以及超过 100 MB 的大体积项。\n\
        归档先写入临时文件，完成后原子替换目标；出错、取消或 Ctrl+C 中断都不会\n\
        留下损坏的归档。在终端中运行时显示打包进度条（重定向 / 管道时自动隐藏）。\n\
        归档内所有条目位于 <目录名>/ 之下，解压后不会散落在当前目录。",
    help_template = HELP_TEMPLATE,
    after_help = AFTER_HELP,
    after_long_help = AFTER_LONG_HELP,
    disable_help_flag = true,
    disable_version_flag = true,
    max_term_width = 100,
    override_usage = "zc [选项] [DIR]"
)]
pub struct Cli {
    /// 要打包的目录 [默认: 当前目录]
    #[arg(
        value_name = "DIR",
        default_value = ".",
        hide_default_value = true,
        value_hint = ValueHint::DirPath,
        help_heading = "参数"
    )]
    pub dir: PathBuf,

    /// 归档格式：zip | tar [默认: zip]
    ///
    ///   zip  各条目独立压缩，兼容性最好，Windows / macOS 可直接打开
    ///   tar  整体压缩，压缩率通常更高；扩展名随算法变化（.tar / .tar.gz / ...）
    #[arg(
        short,
        long,
        value_enum,
        value_name = "FORMAT",
        default_value_t = Format::Zip,
        hide_default_value = true,
        hide_possible_values = true,
        verbatim_doc_comment,
        help_heading = "输出"
    )]
    pub format: Format,

    /// 压缩算法：store | deflate | bzip2 | xz | zstd [默认: deflate]
    ///
    ///   store    不压缩，最快
    ///   deflate  兼容性最好的通用压缩（别名 gzip、gz）
    ///   bzip2    压缩率略高于 deflate，较慢
    ///   xz       压缩率最高，最慢
    ///   zstd     速度与压缩率兼顾，推荐搭配 tar
    #[arg(
        short,
        long,
        value_enum,
        value_name = "ALGO",
        default_value_t = Algo::Deflate,
        hide_default_value = true,
        hide_possible_values = true,
        verbatim_doc_comment,
        help_heading = "输出"
    )]
    pub algo: Algo,

    /// 压缩等级 [默认: 随算法而定]
    ///
    ///   deflate, bzip2  1-9，默认 6
    ///   xz              0-9，默认 6
    ///   zstd            1-22，默认 3
    ///   store           不接受此项
    #[arg(
        short,
        long,
        value_name = "N",
        allow_negative_numbers = true,
        verbatim_doc_comment,
        help_heading = "输出"
    )]
    pub level: Option<i32>,

    /// 输出路径 [默认: ./<目录名>.<扩展名>]
    ///
    /// 缺少对应扩展名时自动补全（如 -o release → release.tar.gz）。
    /// 指向已存在的目录或以 / 结尾时，在该目录下生成 <目录名>.<扩展名>。
    /// 目标已存在时会询问是否覆盖（-y 直接覆盖）。
    #[arg(
        short,
        long,
        value_name = "PATH",
        value_hint = ValueHint::AnyPath,
        verbatim_doc_comment,
        help_heading = "输出"
    )]
    pub output: Option<PathBuf>,

    /// 额外排除的文件或目录（gitignore 语法，可重复或逗号分隔）
    ///
    /// 例：-e 'logs,*.bak' -e src/gen/
    ///   logs     不含 / 时匹配任意层级的同名文件或目录
    ///   /logs    以 / 开头只匹配根目录下的项
    ///   cache/   以 / 结尾只匹配目录
    /// Windows 下可用 \ 作分隔符。只能追加排除：
    /// !pattern 不会重新包含已被 .gitignore 排除的文件。
    #[arg(
        short,
        long,
        value_name = "PATTERN",
        value_delimiter = ',',
        verbatim_doc_comment,
        help_heading = "筛选"
    )]
    pub exclude: Vec<String>,

    /// 只列出将要打包的文件（输出到 stdout），不写入归档
    ///
    /// 仍会显示常见应忽略项与大体积项的提醒，但不会询问。
    /// 可配合 -e 反复调整排除规则。
    #[arg(short = 'n', long, verbatim_doc_comment, help_heading = "行为")]
    pub dry_run: bool,

    /// 跳过所有确认（脚本 / CI 使用）
    ///
    /// 相当于对所有提问回答 y：打包全部文件，覆盖已存在的输出。
    #[arg(short, long, help_heading = "行为")]
    pub yes: bool,

    /// 显示帮助（-h 简要，--help 完整）
    #[arg(short = 'h', long, action = ArgAction::Help, help_heading = "其他")]
    help: Option<bool>,

    /// 显示版本
    #[arg(short = 'V', long, action = ArgAction::Version, help_heading = "其他")]
    version: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// ZIP 归档，各条目独立压缩，兼容性最好
    Zip,
    /// tar 归档，整体压缩；扩展名随算法变化（.tar / .tar.gz / ...）
    Tar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Algo {
    /// 不压缩，最快
    Store,
    /// 兼容性最好的通用压缩（zip 默认 / .tar.gz）
    #[value(alias = "gzip", alias = "gz")]
    Deflate,
    /// 压缩率略高于 deflate，较慢
    Bzip2,
    /// 压缩率最高，最慢
    Xz,
    /// 速度与压缩率兼顾，推荐用于 tar
    Zstd,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
