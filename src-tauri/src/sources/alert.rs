//! 音源更新提示（`updateAlert` 事件）。
//!
//! 洛雪语义：脚本 `send('updateAlert', { log, updateUrl })`，**每次会话只允许一次**，
//! `log` 必填且截断到 1024 字符；是否展示由音源的 `allowShowUpdateAlert` 开关控制。
//!
//! 这里只做「接收 + 拦截 + 存内存」：
//! - 前端 `sources-runtime.ts` 收到 updateAlert 后调 `sources_alert_push`；
//! - 后端按当前启用音源的 `allowShowUpdateAlert` 决定是否放行（关掉就不弹）；
//! - 前端 `sources_alert_take` 取走并弹出（只弹一次，取走即清）。

use std::sync::Mutex;

use serde_json::{json, Value};

static PENDING: Mutex<Option<Value>> = Mutex::new(None);
static SHOWN: Mutex<bool> = Mutex::new(false);

/// 脚本发来 updateAlert：校验 + 按开关决定是否存入待展示。
/// `log` 必填；`updateUrl` 必须是 http(s) 且 ≤1024，否则丢弃该字段。
pub fn push(name: &str, log: &str, update_url: Option<&str>, allow: bool) -> bool {
    if log.trim().is_empty() {
        return false;
    }
    // 每会话只接受一次（即使被拒也记一次，避免脚本反复重试）
    {
        let mut shown = match SHOWN.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if *shown {
            return false;
        }
        *shown = true;
    }
    if !allow {
        return false;
    }
    let text: String = log.chars().take(1024).collect();
    let url = update_url
        .filter(|u| u.len() <= 1024 && (u.starts_with("http://") || u.starts_with("https://")))
        .unwrap_or("")
        .to_string();
    if let Ok(mut g) = PENDING.lock() {
        *g = Some(json!({ "name": name, "log": text, "updateUrl": url }));
    }
    true
}

/// 前端取走待展示的提示（取走即清）。
pub fn take() -> Option<Value> {
    PENDING.lock().ok().and_then(|mut g| g.take())
}

/// 切换音源时重置「本会话已提示」（新音源可以再提示一次）。
pub fn reset() {
    if let Ok(mut g) = SHOWN.lock() {
        *g = false;
    }
    if let Ok(mut g) = PENDING.lock() {
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_per_session_and_allow_flag() {
        reset();
        assert!(!push("x", "", Some("https://a"), true), "空 log 拒绝");
        assert!(push("x", "有新版", Some("https://a/b"), true));
        assert!(!push("x", "再有", Some("https://a"), true), "每会话只一次");
        let v = take().unwrap();
        assert_eq!(v["name"], "x");
        assert_eq!(v["updateUrl"], "https://a/b");
        assert!(take().is_none());
        reset();
        assert!(!push("x", "开关关", Some("https://a"), false));
    }
}
