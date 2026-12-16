//! HTTP 传输层。
//!
//! 只做三件事，别往里塞业务：
//! 1. 统一 UA / Referer / 超时 / 重定向策略（各平台要求不同，靠参数注入）
//! 2. Range 断点续传：支持 206 就接着写，不支持就从头来
//! 3. 流式回调进度，并提供网络错误分类（决定要不要重试）

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;

/// 默认桌面 UA。
///
/// 🔴 保留 `pub const` 是为了**不破坏现有调用点**（有几十处直接引用
/// `UA_PC`）。真正的值以规则为准 —— 需要跟随规则时用 `ua_pc()`。
pub const UA_PC: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
pub const UA_MOBILE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 14_0 like Mac OS X) AppleWebKit/605.1.15";

/// 从规则读桌面 UA（可随规则热更新）。
///
/// 每次调用都读一次 RwLock —— 只在「建连接」时用，不在每块数据上用，
/// 开销可忽略。返回 `String` 而不是 `&str` 是因为规则值在运行时可变。
pub fn ua_pc() -> String {
    let v = crate::download::rules::with_rules(|r| {
        crate::download::rules::network_field(r, "userAgent")
    });
    if v.is_empty() {
        UA_PC.to_string()
    } else {
        v
    }
}

/// 下载/抓取用的 UA：传了 stream.ua 就用它（自定义音源脚本可指定），否则走全局 UA_PC。
pub fn effective_ua(custom: &str) -> String {
    if custom.trim().is_empty() {
        UA_PC.to_string()
    } else {
        custom.to_string()
    }
}

/// 从规则读移动端 UA
pub fn ua_mobile() -> String {
    let v = crate::download::rules::with_rules(|r| {
        crate::download::rules::network_field(r, "userAgentMobile")
    });
    if v.is_empty() {
        UA_MOBILE.to_string()
    } else {
        v
    }
}

/// 网络失败分类：只有「可能自己好」的才值得重试。
#[derive(Debug, Clone)]
pub enum NetError {
    /// 连接/超时/断流 —— 可重试
    Transient(String),
    /// 4xx（除 408/429）—— 重试也没用，通常是链接过期
    Expired(String),
    /// 5xx —— 服务端抖了，可重试
    Server(String),
    /// 本地磁盘问题 —— 重试无意义
    Local(String),
}

impl NetError {
    pub fn retryable(&self) -> bool {
        matches!(self, NetError::Transient(_) | NetError::Server(_))
    }

    pub fn message(&self) -> String {
        match self {
            NetError::Transient(s) | NetError::Expired(s) | NetError::Server(s) | NetError::Local(s) => {
                s.clone()
            }
        }
    }

    /// 链接过期（需要 adapter 刷新地址）而不是简单重试
    pub fn needs_refresh(&self) -> bool {
        matches!(self, NetError::Expired(_))
    }
}

pub fn client() -> Result<Client, NetError> {
    Client::builder()
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(ua_pc())
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| NetError::Transient(format!("网络客户端初始化失败: {e}")))
}

fn classify(status: StatusCode) -> Option<NetError> {
    if status.is_success() {
        return None;
    }
    let msg = format!("服务器返回 {status}");
    if status == StatusCode::REQUEST_TIMEOUT || status == StatusCode::TOO_MANY_REQUESTS {
        Some(NetError::Transient(msg))
    } else if status.is_server_error() {
        Some(NetError::Server(msg))
    } else {
        Some(NetError::Expired(msg))
    }
}

/// 一次传输的结果
pub struct TransferOutcome {
    pub bytes: u64,
    /// 服务端是否给了 Range（206），false 表示本次是从 0 重来的
    pub resumed: bool,
    pub content_type: String,
}

/// 流式下载到 `tmp_path`，带断点续传。
///
/// - `tmp_path` 已存在且非空 → 带 `Range: bytes=N-` 续传
/// - 服务端返回 206 → 追加写
/// - 服务端返回 200（不认 Range）→ 截断文件从头写，`resumed=false`
/// - `on_progress(已写入总量, 总量估计)` 每块都回调；总量为 0 表示未知
pub fn download_to_file(
    client: &Client,
    url: &str,
    referer: &str,
    tmp_path: &Path,
    mut on_progress: impl FnMut(u64, u64),
    mut cancelled: impl FnMut() -> bool,
) -> Result<TransferOutcome, NetError> {
    download_to_file_with_ua(client, url, referer, "", tmp_path, on_progress, cancelled)
}

pub fn download_to_file_with_ua(
    client: &Client,
    url: &str,
    referer: &str,
    ua: &str,
    tmp_path: &Path,
    mut on_progress: impl FnMut(u64, u64),
    mut cancelled: impl FnMut() -> bool,
) -> Result<TransferOutcome, NetError> {
    let offset = std::fs::metadata(tmp_path).map(|m| m.len()).unwrap_or(0);

    let mut req = client.get(url).header("User-Agent", effective_ua(ua));
    if !referer.is_empty() {
        req = req.header("Referer", referer);
    }
    if offset > 0 {
        req = req.header("Range", format!("bytes={offset}-"));
    }

    let mut resp: Response = req
        .send()
        .map_err(|e| NetError::Transient(format!("请求失败: {e}")))?;

    if let Some(err) = classify(resp.status()) {
        return Err(err);
    }
    let resumed = resp.status() == StatusCode::PARTIAL_CONTENT;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    // 总大小：206 的 Content-Length 是「剩余部分」
    let remaining = resp.content_length().unwrap_or(0);
    let total = if resumed {
        offset + remaining
    } else {
        remaining
    };

    let start = if resumed { offset } else { 0 };
    let mut file = if resumed {
        let mut f = OpenOptions::new()
            .append(true)
            .open(tmp_path)
            .map_err(|e| NetError::Local(format!("打开临时文件失败: {e}")))?;
        f.seek(SeekFrom::End(0))
            .map_err(|e| NetError::Local(format!("定位临时文件失败: {e}")))?;
        f
    } else {
        // 不认 Range 就从零开始，别把两段拼一起
        File::create(tmp_path).map_err(|e| NetError::Local(format!("创建临时文件失败: {e}")))?
    };

    let mut written = start;
    let mut buf = vec![0u8; 64 * 1024];
    on_progress(written, total);

    loop {
        if cancelled() {
            let _ = file.flush();
            return Err(NetError::Transient("已取消".into()));
        }
        let reader = &mut resp;
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                file.write_all(&buf[..n])
                    .map_err(|e| NetError::Local(format!("写入失败: {e}")))?;
                n
            }
            Err(e) => {
                let _ = file.flush();
                return Err(NetError::Transient(format!("下载中断: {e}")));
            }
        };
        if n == 0 {
            break;
        }
        written += n as u64;
        on_progress(written, total.max(written));
    }
    file.flush()
        .map_err(|e| NetError::Local(format!("flush 失败: {e}")))?;
    Ok(TransferOutcome {
        bytes: written,
        resumed,
        content_type,
    })
}

/// 小文件一次性取回（歌词、封面），带 Referer。限制最大字节数防爆内存。
pub fn fetch_bytes(
    client: &Client,
    url: &str,
    referer: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    fetch_bytes_with_ua(client, url, referer, "", max_bytes)
}

pub fn fetch_bytes_with_ua(
    client: &Client,
    url: &str,
    referer: &str,
    ua: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, NetError> {
    let mut req = client.get(url).header("User-Agent", effective_ua(ua));
    if !referer.is_empty() {
        req = req.header("Referer", referer);
    }
    let resp = req.send().map_err(|e| NetError::Transient(format!("请求失败: {e}")))?;
    if let Some(err) = classify(resp.status()) {
        return Err(err);
    }
    let mut buf = Vec::new();
    let mut limited = resp.take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| NetError::Transient(format!("读取失败: {e}")))?;
    if buf.len() > max_bytes {
        return Err(NetError::Local(format!("响应超过 {} 字节上限", max_bytes)));
    }
    Ok(buf)
}

#[allow(dead_code)]
pub fn fetch_text(client: &Client, url: &str, referer: &str) -> Result<String, NetError> {
    let bytes = fetch_bytes(client, url, referer, 4 * 1024 * 1024)?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

pub fn fetch_json(client: &Client, url: &str, referer: &str) -> Result<serde_json::Value, NetError> {
    let bytes = fetch_bytes(client, url, referer, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|e| NetError::Transient(format!("JSON 解析失败: {e}")))
}

/// 带自定义 UA 的 JSON 拉取（咪咕等移动端接口需要 iPhone UA）
pub fn fetch_json_with_ua(
    client: &Client,
    url: &str,
    referer: &str,
    ua: &str,
) -> Result<serde_json::Value, NetError> {
    let bytes = fetch_bytes_with_ua(client, url, referer, ua, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|e| NetError::Transient(format!("JSON 解析失败: {e}")))
}

/// 跟随重定向取最终 URL（短链解析用）
pub fn follow(client: &Client, url: &str, referer: &str) -> String {
    let mut req = client.get(url);
    if !referer.is_empty() {
        req = req.header("Referer", referer);
    }
    req.send()
        .map(|r| r.url().to_string())
        .unwrap_or_else(|_| url.to_string())
}

/// 由 Content-Type 猜图片 mime；拿不到就按扩展名推，最后兜底 jpeg。
pub fn sniff_image_mime(content_type: &str, url_or_path: &str) -> String {
    let ct = content_type.to_ascii_lowercase();
    if ct.starts_with("image/") {
        return ct.split(';').next().unwrap_or("image/jpeg").trim().to_string();
    }
    let p = url_or_path.to_ascii_lowercase();
    if p.ends_with(".png") {
        "image/png".into()
    } else if p.ends_with(".webp") {
        "image/webp".into()
    } else if p.ends_with(".gif") {
        "image/gif".into()
    } else if p.ends_with(".bmp") {
        "image/bmp".into()
    } else {
        "image/jpeg".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_classes() {
        assert!(classify(StatusCode::OK).is_none());
        assert!(matches!(
            classify(StatusCode::NOT_FOUND),
            Some(NetError::Expired(_))
        ));
        assert!(classify(StatusCode::BAD_GATEWAY).unwrap().retryable());
        assert!(matches!(
            classify(StatusCode::TOO_MANY_REQUESTS),
            Some(NetError::Transient(_))
        ));
    }

    #[test]
    fn mime_sniffing() {
        assert_eq!(sniff_image_mime("image/png; charset=x", "a"), "image/png");
        assert_eq!(sniff_image_mime("", "https://a/b.webp"), "image/webp");
        assert_eq!(sniff_image_mime("", "https://a/b"), "image/jpeg");
    }
}

/// 查询串编码（只保留 RFC3986 unreserved，其余全部 %XX）。
///
/// 不引 `urlencoding` crate：这里只需要一个函数，而且必须对中文按键
/// 逐个字节编码（`bytes()` 而不是 `chars()`），否则多字节字符会被拆错。
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod encode_tests {
    use super::urlencode;

    #[test]
    fn encodes_chinese_and_spaces() {
        assert_eq!(urlencode("周杰伦"), "%E5%91%A8%E6%9D%B0%E4%BC%A6");
        assert_eq!(urlencode("a b"), "a%20b");
        assert_eq!(urlencode("abc-_.~"), "abc-_.~");
    }
}
