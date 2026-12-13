//! 极简日志：追加写入 `logs/aurora.log`，超 1MB 自动轮转。
//!
//! 只记关键事件（启动、音频流打开、错误），不做逐帧记录，
//! 长期运行也不会把磁盘写满。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static SINK: OnceLock<Mutex<(PathBuf, Instant)>> = OnceLock::new();

pub fn init(dir: &Path) {
    let logs = dir.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let path = logs.join("aurora.log");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 1024 * 1024 {
            let _ = std::fs::rename(&path, logs.join("aurora.log.1"));
        }
    }
    let _ = SINK.set(Mutex::new((path, Instant::now())));
    log("---- Aurora Music 启动 ----");
}

pub fn log(msg: &str) {
    let Some(lock) = SINK.get() else {
        return;
    };
    let Ok(mut guard) = lock.lock() else {
        return;
    };
    let (path, start) = &*guard;
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{:>9.3}s] {}", start.elapsed().as_secs_f64(), msg);
    }
}
