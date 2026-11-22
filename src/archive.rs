//! 归档格式、压缩参数与写入。

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use indicatif::ProgressBar;
use jiff::tz::TimeZone;

use crate::cli::{Algo, Format};
use crate::interrupt;
use crate::scan::{FileEntry, entry_name, rel_str};

/// 写出缓冲区大小
const BUF_SIZE: usize = 256 * 1024;

/// 临时归档文件名前缀与后缀：`.zc-XXXXXX.tmp`
pub const TEMP_PREFIX: &str = ".zc-";
pub const TEMP_SUFFIX: &str = ".tmp";

impl Algo {
    /// (最小, 最大, 默认)；store 无等级
    pub fn level_range(self) -> Option<(i32, i32, i32)> {
        match self {
            Algo::Store => None,
            Algo::Deflate | Algo::Bzip2 => Some((1, 9, 6)),
            Algo::Xz => Some((0, 9, 6)),
            Algo::Zstd => Some((1, 22, 3)),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Algo::Store => "store",
            Algo::Deflate => "deflate",
            Algo::Bzip2 => "bzip2",
            Algo::Xz => "xz",
            Algo::Zstd => "zstd",
        }
    }
}

/// 格式 + 算法对应的扩展名（不含前导点）
pub fn ext(format: Format, algo: Algo) -> &'static str {
    match (format, algo) {
        (Format::Zip, _) => "zip",
        (Format::Tar, Algo::Store) => "tar",
        (Format::Tar, Algo::Deflate) => "tar.gz",
        (Format::Tar, Algo::Bzip2) => "tar.bz2",
        (Format::Tar, Algo::Xz) => "tar.xz",
        (Format::Tar, Algo::Zstd) => "tar.zst",
    }
}

/// 校验压缩等级，未指定时取算法默认值；store 返回 0
pub fn resolve_level(algo: Algo, level: Option<i32>) -> Result<i32> {
    match (algo.level_range(), level) {
        (None, Some(_)) => bail!("store 不压缩，不能设置压缩等级"),
        (None, None) => Ok(0),
        (Some((lo, hi, def)), l) => {
            let l = l.unwrap_or(def);
            if (lo..=hi).contains(&l) {
                Ok(l)
            } else {
                bail!("{} 的压缩等级范围是 {lo}-{hi}，收到 {l}", algo.name())
            }
        }
    }
}

/// 计算输出路径：
/// - 未指定：`<name>.<ext>`
/// - 指向已存在的目录或以路径分隔符结尾：`<output>/<name>.<ext>`
/// - 已带 `.<ext>`：原样使用；否则补上 `.<ext>`
pub fn output_path(output: Option<&Path>, name: &str, ext: &str) -> PathBuf {
    let file = format!("{name}.{ext}");
    let Some(o) = output else {
        return PathBuf::from(file);
    };
    let s = o.to_string_lossy();
    if o.is_dir() || s.ends_with(std::path::is_separator) {
        o.join(file)
    } else if s.ends_with(&format!(".{ext}")) {
        o.to_path_buf()
    } else {
        PathBuf::from(format!("{s}.{ext}"))
    }
}

/// 待写入归档的完整描述
pub struct Job<'a> {
    pub format: Format,
    pub algo: Algo,
    pub level: i32,
    /// 源目录（绝对路径）
    pub dir: &'a Path,
    /// 归档内的顶层目录名
    pub name: &'a str,
    pub files: &'a [FileEntry],
    /// 进度条，按读取的原始字节推进
    pub progress: &'a ProgressBar,
}

/// 原子写出归档：先写同目录下的临时文件，落盘后再重命名覆盖目标。
/// 出错、Ctrl+C 中断都会删除临时文件，目标文件保持原样。返回归档大小。
pub fn write_atomic(out: &Path, job: &Job) -> Result<u64> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMP_PREFIX).suffix(TEMP_SUFFIX);
    #[cfg(unix)]
    {
        // 默认临时文件为 0600；改为 0666 并交给 umask，与普通新建文件一致
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut tmp = builder
        .tempfile_in(parent)
        .with_context(|| format!("无法在 {} 创建临时文件", parent.display()))?;
    let guard = interrupt::track(tmp.path());

    write(tmp.as_file_mut(), job)?;
    job.progress.set_message("正在写入磁盘…");
    tmp.as_file().sync_all().context("同步归档到磁盘失败")?;
    let size = tmp.as_file().metadata().context("读取归档大小失败")?.len();
    interrupt::commit(guard, || tmp.persist(out))
        .map_err(|e| e.error)
        .with_context(|| format!("无法写入 {}", out.display()))?;
    Ok(size)
}

fn write(out: &mut File, job: &Job) -> Result<()> {
    let out = BufWriter::with_capacity(BUF_SIZE, out);
    let l = job.level as u32;
    let mut w = match (job.format, job.algo) {
        (Format::Zip, _) => write_zip(out, job)?,
        (Format::Tar, Algo::Store) => write_tar(out, job)?,
        (Format::Tar, Algo::Deflate) => {
            let enc = flate2::write::GzEncoder::new(out, flate2::Compression::new(l));
            write_tar(enc, job)?.finish()?
        }
        (Format::Tar, Algo::Bzip2) => {
            let enc = bzip2::write::BzEncoder::new(out, bzip2::Compression::new(l));
            write_tar(enc, job)?.finish()?
        }
        (Format::Tar, Algo::Xz) => {
            let enc = lzma_rust2::XzWriter::new(out, lzma_rust2::XzOptions::with_preset(l))?;
            write_tar(enc, job)?.finish()?
        }
        (Format::Tar, Algo::Zstd) => {
            let enc = zstd::Encoder::new(out, job.level)?;
            write_tar(enc, job)?.finish()?
        }
    };
    // BufWriter 在 drop 时会吞掉错误，必须显式 flush
    w.flush().context("写入归档失败")?;
    Ok(())
}

fn write_zip<W: Write + Seek>(out: W, job: &Job) -> Result<W> {
    use zip::CompressionMethod as M;
    let (method, level) = match job.algo {
        Algo::Store => (M::Stored, None),
        Algo::Deflate => (M::Deflated, Some(i64::from(job.level))),
        Algo::Bzip2 => (M::Bzip2, Some(i64::from(job.level))),
        Algo::Xz => (M::Xz, Some(i64::from(job.level))),
        Algo::Zstd => (M::Zstd, Some(i64::from(job.level))),
    };
    let tz = TimeZone::system();
    let mut zip = zip::ZipWriter::new(out);
    for (i, f) in job.files.iter().enumerate() {
        job.report(i, f);
        let path = job.dir.join(&f.rel);
        let src = File::open(&path).with_context(|| format!("打开 {} 失败", path.display()))?;
        let meta = src
            .metadata()
            .with_context(|| format!("读取 {} 的元数据失败", path.display()))?;
        #[allow(unused_mut)]
        let mut opts = zip::write::SimpleFileOptions::default()
            .compression_method(method)
            .compression_level(level)
            .large_file(meta.len() >= u64::from(u32::MAX))
            .last_modified_time(zip_time(meta.modified().ok(), &tz));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            opts = opts.unix_permissions(meta.permissions().mode());
        }
        let entry = entry_name(job.name, &f.rel);
        zip.start_file(entry.as_str(), opts)
            .with_context(|| format!("写入条目 {entry} 失败"))?;
        io::copy(&mut job.progress.wrap_read(src), &mut zip)
            .with_context(|| format!("压缩 {} 失败", path.display()))?;
    }
    job.progress.set_message("正在完成压缩…");
    zip.finish().context("写入 zip 目录失败")
}

impl Job<'_> {
    /// 在进度条上显示当前文件
    fn report(&self, i: usize, f: &FileEntry) {
        if !self.progress.is_hidden() {
            self.progress
                .set_message(format!("[{}/{}] {}", i + 1, self.files.len(), rel_str(&f.rel)));
        }
    }
}

/// 文件修改时间 → zip 的 DOS 时间戳（本地时区，范围 1980-2107，超出则用 1980-01-01）
fn zip_time(mtime: Option<SystemTime>, tz: &TimeZone) -> zip::DateTime {
    mtime
        .and_then(|t| jiff::Timestamp::try_from(t).ok())
        .and_then(|ts| zip::DateTime::try_from(ts.to_zoned(tz.clone()).datetime()).ok())
        .unwrap_or_default()
}

fn write_tar<W: Write>(out: W, job: &Job) -> Result<W> {
    let mut tar = tar::Builder::new(out);
    for (i, f) in job.files.iter().enumerate() {
        job.report(i, f);
        let path = job.dir.join(&f.rel);
        let src = File::open(&path).with_context(|| format!("打开 {} 失败", path.display()))?;
        let meta = src
            .metadata()
            .with_context(|| format!("读取 {} 的元数据失败", path.display()))?;
        // 与 append_path_with_name 相同：GNU 头、完整保留 mtime / 权限 / 属主；
        // 改为自己打开文件，以便把读取过程接入进度条
        let mut header = tar::Header::new_gnu();
        header.set_metadata_in_mode(&meta, tar::HeaderMode::Complete);
        // 头里已写定大小；文件若在打包期间变大，只取前 size 字节，避免归档错位
        let data = job.progress.wrap_read(src.take(meta.len()));
        tar.append_data(&mut header, entry_name(job.name, &f.rel), data)
            .with_context(|| format!("打包 {} 失败", path.display()))?;
    }
    job.progress.set_message("正在完成压缩…");
    tar.into_inner().context("写入 tar 结尾失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Algo; 5] = [Algo::Store, Algo::Deflate, Algo::Bzip2, Algo::Xz, Algo::Zstd];

    #[test]
    fn ext_for_every_combo() {
        for a in ALL {
            assert_eq!(ext(Format::Zip, a), "zip");
        }
        assert_eq!(ext(Format::Tar, Algo::Store), "tar");
        assert_eq!(ext(Format::Tar, Algo::Deflate), "tar.gz");
        assert_eq!(ext(Format::Tar, Algo::Bzip2), "tar.bz2");
        assert_eq!(ext(Format::Tar, Algo::Xz), "tar.xz");
        assert_eq!(ext(Format::Tar, Algo::Zstd), "tar.zst");
    }

    #[test]
    fn level_defaults() {
        assert_eq!(resolve_level(Algo::Store, None).unwrap(), 0);
        assert_eq!(resolve_level(Algo::Deflate, None).unwrap(), 6);
        assert_eq!(resolve_level(Algo::Bzip2, None).unwrap(), 6);
        assert_eq!(resolve_level(Algo::Xz, None).unwrap(), 6);
        assert_eq!(resolve_level(Algo::Zstd, None).unwrap(), 3);
    }

    #[test]
    fn level_bounds() {
        let ok = [
            (Algo::Deflate, 1),
            (Algo::Deflate, 9),
            (Algo::Bzip2, 1),
            (Algo::Bzip2, 9),
            (Algo::Xz, 0),
            (Algo::Xz, 9),
            (Algo::Zstd, 1),
            (Algo::Zstd, 22),
        ];
        for (a, l) in ok {
            assert_eq!(resolve_level(a, Some(l)).unwrap(), l, "{} {l}", a.name());
        }
        let bad = [
            (Algo::Deflate, 0),
            (Algo::Deflate, 10),
            (Algo::Bzip2, 0),
            (Algo::Bzip2, 10),
            (Algo::Xz, -1),
            (Algo::Xz, 10),
            (Algo::Zstd, 0),
            (Algo::Zstd, 23),
        ];
        for (a, l) in bad {
            let e = resolve_level(a, Some(l)).unwrap_err().to_string();
            assert!(e.contains(a.name()), "{e}");
        }
        assert!(resolve_level(Algo::Store, Some(0)).is_err());
    }

    #[test]
    fn output_path_rules() {
        assert_eq!(output_path(None, "proj", "zip"), PathBuf::from("proj.zip"));
        assert_eq!(
            output_path(Some("out".as_ref()), "proj", "tar.gz"),
            PathBuf::from("out.tar.gz")
        );
        assert_eq!(
            output_path(Some("out.tar.gz".as_ref()), "p", "tar.gz"),
            PathBuf::from("out.tar.gz")
        );
        // 扩展名不匹配时补上正确的
        assert_eq!(
            output_path(Some("out.zip".as_ref()), "p", "tar.xz"),
            PathBuf::from("out.zip.tar.xz")
        );
        // 只有 .gz 不算 .tar.gz
        assert_eq!(
            output_path(Some("a.gz".as_ref()), "p", "tar.gz"),
            PathBuf::from("a.gz.tar.gz")
        );
        assert_eq!(output_path(Some("d/x".as_ref()), "p", "zip"), PathBuf::from("d/x.zip"));
        // 以分隔符结尾视为目录（即使尚不存在）
        assert_eq!(
            output_path(Some("nope/".as_ref()), "p", "zip"),
            Path::new("nope/").join("p.zip")
        );
    }

    #[test]
    fn output_path_into_existing_dir() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(
            output_path(Some(t.path()), "proj", "tar.zst"),
            t.path().join("proj.tar.zst")
        );
    }

    #[test]
    fn zip_time_bounds() {
        let tz = TimeZone::UTC;
        assert_eq!(zip_time(None, &tz), zip::DateTime::default());
        assert_eq!(
            zip_time(Some(SystemTime::UNIX_EPOCH), &tz),
            zip::DateTime::default(),
            "1970 早于 zip 下限"
        );
        // 2001-09-09 01:46:40 UTC
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let d = zip_time(Some(t), &tz);
        assert_eq!(
            (d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second()),
            (2001, 9, 9, 1, 46, 40)
        );
    }
}
