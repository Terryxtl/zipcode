# zc

> 尊重 `.gitignore` 的项目打包压缩工具

[![Rust](https://img.shields.io/badge/rust-1.89%2B-orange?logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green)](#-许可证)
![Formats](https://img.shields.io/badge/formats-zip%20%7C%20tar.gz%20%7C%20tar.bz2%20%7C%20tar.xz%20%7C%20tar.zst-blue)

`zc` 按目录内的 `.gitignore` 规则收集文件，打包为 zip 或 tar 归档。打包前会提醒你**未被忽略的构建产物、依赖目录、敏感文件**，以及**超过 100 MB 的大体积项**，避免把 `node_modules/`、`target/`、`.env` 一并打进去。

```sh
zc            # 把当前目录打包为 ./<目录名>.zip
```

## ✨ 特性

- 📁 **遵守 `.gitignore`**：支持各级 `.gitignore` 与 `!` 取反；不读取全局配置，结果不依赖本机 git 设置
- ⚠️ **打包前提醒**：常见应忽略项与大文件会列出并询问，可一键排除
- 🗜️ **多种格式**：zip / tar，配合 store、deflate、bzip2、xz、zstd 五种算法
- 🛡️ **原子写入**：先写临时文件再替换目标，出错、取消或 <kbd>Ctrl</kbd>+<kbd>C</kbd> 都不会留下损坏的归档
- 📦 **整洁的归档结构**：所有条目位于 `<目录名>/` 之下，解压不会散落一地
- 📊 **进度条**：在终端中显示进度，重定向或管道时自动隐藏
- 🤖 **脚本友好**：`-y` 非交互运行，`-n` 只预览文件列表，退出码语义明确

## 📥 安装

需要 Rust 1.89 及以上版本。

```sh
cargo install --git https://github.com/Terryxtl/zipcode
```

或从源码构建：

```sh
git clone https://github.com/Terryxtl/zipcode
cd zipcode
cargo build --release   # 产物位于 target/release/zc
```

## 🚀 用法

```text
zc [选项] [DIR]
```

### 示例

```sh
zc                              # 打包当前目录为 ./<目录名>.zip
zc ~/proj -f tar -a zstd        # 打包为 ./proj.tar.zst
zc . -o dist/ -l 9              # 最高等级压缩，输出到 dist/<目录名>.zip
zc -e 'logs,*.bak' -e docs/tmp/ # 额外排除日志、备份文件与指定目录
zc -n -e target/                # 预览排除 target/ 后会打包哪些文件
zc -y -f tar -a xz -o release   # 非交互运行（脚本 / CI），生成 release.tar.xz
```

### 选项

| 选项 | 说明 | 默认值 |
| --- | --- | --- |
| `DIR` | 要打包的目录 | 当前目录 |
| `-f, --format <FORMAT>` | 归档格式：`zip` \| `tar` | `zip` |
| `-a, --algo <ALGO>` | 压缩算法：`store` \| `deflate` \| `bzip2` \| `xz` \| `zstd` | `deflate` |
| `-l, --level <N>` | 压缩等级（范围随算法而定） | 随算法而定 |
| `-o, --output <PATH>` | 输出路径；缺少扩展名时自动补全，指向目录时在其下生成 | `./<目录名>.<扩展名>` |
| `-e, --exclude <PATTERN>` | 额外排除规则（gitignore 语法，可重复或逗号分隔） | — |
| `-n, --dry-run` | 只列出将要打包的文件（stdout），不写入归档 | — |
| `-y, --yes` | 跳过所有确认 | — |
| `-h` / `--help` | 简要 / 完整帮助 | — |
| `-V, --version` | 显示版本 | — |

> [!TIP]
> `deflate` 也可写作 `gzip` 或 `gz`。

### 格式与扩展名

| 格式 + 算法 | 扩展名 | 说明 |
| --- | --- | --- |
| zip + 任意算法 | `.zip` | 各条目独立压缩，Windows / macOS 可直接打开 |
| tar + store | `.tar` | 不压缩 |
| tar + deflate | `.tar.gz` | 兼容性最好 |
| tar + bzip2 | `.tar.bz2` | 压缩率略高，较慢 |
| tar + xz | `.tar.xz` | 压缩率最高，最慢 |
| tar + zstd | `.tar.zst` | 速度与压缩率兼顾，**推荐** |

> [!WARNING]
> zip 内使用 bzip2 / xz / zstd 时，部分系统自带的解压工具无法打开。

### 压缩等级

| 算法 | 范围 | 默认 |
| --- | --- | --- |
| deflate、bzip2 | 1–9 | 6 |
| xz | 0–9 | 6 |
| zstd | 1–22 | 3（19 以上内存占用显著增加） |
| store | 不接受 `-l` | — |

## 🔍 筛选规则

按以下顺序依次生效：

1. 遵守目录内各级 `.gitignore`（含 `!` 取反）；**不**读取上级目录、全局 gitignore 与 `.git/info/exclude`
2. 始终排除 `.git/`、输出文件本身，以及被强制终止时遗留的 `.zc-*.tmp` 临时归档
3. 应用 `-e` / `--exclude` 指定的额外规则
4. 常见应忽略项（`node_modules/`、`target/`、`.env` 等）若仍在列表中，列出并询问
5. 体积 ≥ 100 MB 的文件或文件夹，列出并询问

空文件夹与符号链接不会被打包。

`-e` 规则写法：

| 写法 | 含义 |
| --- | --- |
| `logs` | 不含 `/` 时匹配任意层级的同名文件或目录 |
| `/logs` | 以 `/` 开头只匹配根目录下的项 |
| `cache/` | 以 `/` 结尾只匹配目录 |

> [!NOTE]
> `-e` 只能追加排除，`!pattern` 不会重新包含已被 `.gitignore` 排除的文件。Windows 下可用 `\` 作分隔符。

## 💬 交互确认

以下情况会询问：未找到 `.gitignore`、发现常见应忽略项、发现大体积项、输出文件已存在。

```text
仍要继续打包吗？ [y] 全部打包 / [e] 排除以上项后打包 / [N] 取消:
```

- `-y` 跳过全部确认
- `-n` 只显示提示而不询问

提示、警告与结果摘要均输出到 **stderr**；**stdout** 仅用于 `-n` 的文件列表，方便管道处理。

## ⚙️ 配置

常见应忽略项读取自 `~/.zc/ignore`（gitignore 语法），首次运行时自动生成，可自由增删；清空文件即关闭该提醒，删除后下次运行会重新生成默认内容。

设置环境变量 `ZC_HOME` 可指定其他配置目录。

<details>
<summary>默认规则一览</summary>

| 类别 | 规则 |
| --- | --- |
| 构建产物 | `target/` `dist/` `build/` `out/` `bin/` `obj/` `cmake-build-*/` `DerivedData/` |
| 依赖与包管理 | `node_modules/` `bower_components/` `.pnpm-store/` `Pods/` `.dart_tool/` `.terraform/` |
| Python | `.venv/` `venv/` `__pycache__/` `*.pyc` `*.egg-info/` `.eggs/` `.tox/` `.pytest_cache/` `.mypy_cache/` `.ruff_cache/` `.ipynb_checkpoints/` |
| 前端框架与缓存 | `.next/` `.nuxt/` `.svelte-kit/` `.angular/` `.turbo/` `.parcel-cache/` `.cache/` `.expo/` |
| 测试覆盖率 | `coverage/` `htmlcov/` `.nyc_output/` |
| IDE 与系统 | `.idea/` `.vscode/` `.vs/` `.gradle/` `.DS_Store` `Thumbs.db` `__MACOSX/` |
| 杂项文件 | `*.log` `.env` `*.class` `*.swp` `*.tmp` |

</details>

## 🚦 退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 成功（含 `--dry-run`） |
| `1` | 运行出错 |
| `2` | 命令行参数错误 |
| `3` | 已取消：用户拒绝确认，或标准输入已关闭（非交互环境请加 `-y`） |
| `130` | 被 <kbd>Ctrl</kbd>+<kbd>C</kbd>（或 SIGTERM / SIGHUP）中断，未完成的临时归档已删除 |

## 🛠️ 开发

```sh
cargo test
cargo clippy --all-targets
cargo fmt
```

## 📄 许可证

本项目采用以下任一许可证授权，由你选择：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）

除非你明确声明，否则你有意提交给本项目的任何贡献，按 Apache-2.0 许可证的定义，均以上述双许可证授权，不附加任何额外条款或条件。
