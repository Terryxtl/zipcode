//! Ctrl+C / 终止信号处理：删除正在写入的临时归档后退出，避免留下半成品。
//!
//! 写入期间通过 [`track`] 登记临时文件路径；信号处理线程在退出前删除它。
//! 改名为最终文件的那一步在 [`commit`] 中持锁完成，信号处理只能发生在其之前或之后，
//! 不会误删已经完成的归档。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// 被信号中断时的退出码（128 + SIGINT，与 shell 约定一致）
pub const EXIT_INTERRUPTED: i32 = 130;

/// 当前正在写入的临时文件
static PENDING: Mutex<Option<PathBuf>> = Mutex::new(None);

fn pending() -> MutexGuard<'static, Option<PathBuf>> {
    // 处理线程随时可能介入，锁中毒也继续使用其中的数据
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 注册 Ctrl+C（Unix 下还有 SIGTERM / SIGHUP）处理程序。注册失败只警告，不影响打包。
pub fn install() {
    if let Err(e) = ctrlc::set_handler(|| {
        let removed = cleanup();
        eprintln!();
        if removed {
            eprintln!("已中断，已删除未完成的归档");
        } else {
            eprintln!("已中断");
        }
        std::process::exit(EXIT_INTERRUPTED);
    }) {
        eprintln!("警告: 无法注册 Ctrl+C 处理程序（{e}），中断时可能残留临时文件");
    }
}

/// 登记正在写入的临时文件；返回的守卫在 drop 时取消登记
#[must_use = "守卫被丢弃后临时文件即不再受保护"]
pub fn track(path: &Path) -> Tracked {
    *pending() = Some(path.to_path_buf());
    Tracked
}

/// [`track`] 返回的守卫
pub struct Tracked;

impl Drop for Tracked {
    fn drop(&mut self) {
        *pending() = None;
    }
}

/// 持锁执行最终的改名操作并取消登记：信号处理要么在此之前删除临时文件，
/// 要么在此之后发现无事可做，二者不会交错。
pub fn commit<T>(_guard: Tracked, f: impl FnOnce() -> T) -> T {
    let mut p = pending();
    let r = f();
    *p = None;
    r
}

/// 删除已登记的临时文件，返回是否删除了文件
fn cleanup() -> bool {
    pending().take().is_some_and(|p| fs::remove_file(p).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // PENDING 是进程级全局状态，相关断言放在同一个测试里顺序执行
    #[test]
    fn track_cleanup_and_commit() {
        let dir = tempfile::tempdir().unwrap();

        // 文件仍处于打开状态时也能删除（Windows 下依赖 FILE_SHARE_DELETE）
        let tmp = tempfile::Builder::new()
            .prefix(".zc-")
            .suffix(".tmp")
            .tempfile_in(dir.path())
            .unwrap();
        let path = tmp.path().to_path_buf();
        let guard = track(&path);
        assert!(cleanup());
        assert!(!path.exists(), "临时文件应被删除");
        assert!(!cleanup(), "删除后不再重复处理");
        drop(guard);
        drop(tmp);

        // 守卫 drop 后取消登记
        let p = dir.path().join("a.tmp");
        fs::write(&p, "x").unwrap();
        drop(track(&p));
        assert!(!cleanup());
        assert!(p.exists());

        // commit 之后，信号处理不得删除任何文件
        let out = dir.path().join("out.zip");
        commit(track(&p), || fs::rename(&p, &out)).unwrap();
        fs::write(&p, "同名新文件").unwrap();
        assert!(!cleanup());
        assert!(p.exists() && out.exists());
    }
}
