//! 音源账号凭据：存进**系统凭据管理器**，不落明文 JSON。
//!
//! 为什么不用 `settings.json`：
//! Cookie / authst 等同于账号密码，写在明文 JSON 里能被任何进程读走；
//! 系统凭据管理器（Windows Credential Manager / macOS Keychain /
//! libsecret）有系统级加密和访问控制，是这类数据的正确归属。
//!
//! 设计取舍：
//! - **内存里保留一份**（`CredentialStore`），adapter 每次请求直接读，
//!   不用每首歌都去系统凭据库里查一次（那是有系统调用的，慢）。
//! - 前端永远拿不到凭据原文 —— `status()` 只回「有没有 / 多大 / 何时设置」。
//! - 拿不到凭据不是错误：未登录照样能下免费曲目。

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 凭据服务名（在系统凭据管理器里的分组）
const SERVICE: &str = "com.fiveyears.auroramusic.music-source";

/// 一个平台的登录凭据。
///
/// 不同平台需要的字段不一样，但统一用「一堆键值对」承载：
/// - 网易云：`cookie`（`MUSIC_U=...` 整串）
/// - 酷狗：`token` / `userid`（或整串 `cookie`）
/// - QQ 音乐：`uin` + `authst`（拼成 Cookie 用）
///
/// 这样加平台不用改结构体，也不用改凭据库的键。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCredential {
    pub platform: String,
    /// 显示用的账号名（QQ 号 / 昵称），仅用于 UI 回显，不是机密
    #[serde(default)]
    pub account: String,
    /// 机密字段：cookie / token / authst 等
    #[serde(default)]
    pub fields: HashMap<String, String>,
}

impl PlatformCredential {
    #[allow(dead_code)]
    pub fn new(platform: &str) -> Self {
        Self {
            platform: platform.to_string(),
            account: String::new(),
            fields: HashMap::new(),
        }
    }

    #[allow(dead_code)]
    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        let v = value.into();
        if !v.trim().is_empty() {
            self.fields.insert(key.to_string(), v);
        }
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// 拼成 HTTP `Cookie` 头。缺字段返回 None（= 未登录）。
    pub fn cookie_header(&self) -> Option<String> {
        match self.platform.as_str() {
            // 网易云：用户可能整串粘贴，也可能只给 MUSIC_U
            "netease" => {
                if let Some(c) = self.get("cookie") {
                    return Some(c.to_string());
                }
                // 用户可能只复制值，也可能整行复制成 `MUSIC_U=xxx`，两种都接受
                self.get("MUSIC_U")
                    .map(|u| {
                        if u.contains('=') {
                            format!("{}; os=pc", u.trim_end_matches(';'))
                        } else {
                            format!("MUSIC_U={u}; os=pc")
                        }
                    })
                    .or_else(|| {
                        self.get("MUSIC_U".to_lowercase().as_str())
                            .map(|u| format!("MUSIC_U={u}; os=pc"))
                    })
            }
            // 酷狗：token + userid
            "kugou" => {
                if let Some(c) = self.get("cookie") {
                    return Some(c.to_string());
                }
                match (self.get("token"), self.get("userid")) {
                    (Some(t), Some(u)) => Some(format!("token={t}; userid={u}; KugooID={u}")),
                    (Some(t), None) => Some(format!("token={t}")),
                    _ => None,
                }
            }
            // QQ：uin + authst 直接当 Cookie
            "qqmusic" => {
                if let Some(c) = self.get("cookie") {
                    return Some(c.to_string());
                }
                match (self.get("uin"), self.get("authst")) {
                    (Some(u), Some(a)) => Some(format!("uin={u}; qm_keyst={a}")),
                    _ => None,
                }
            }
            _ => self.get("cookie").map(|s| s.to_string()),
        }
    }

    /// UI 回显用：不暴露任何机密
    pub fn masked_summary(&self) -> String {
        if self.is_empty() {
            return "未登录".into();
        }
        let who = if self.account.is_empty() {
            "已登录".to_string()
        } else {
            // 账号只露头尾，中间打码
            let a = &self.account;
            if a.len() <= 4 {
                a.clone()
            } else {
                format!("{}***{}", &a[..2], &a[a.len() - 2..])
            }
        };
        format!("{who} · {} 项凭据", self.fields.len())
    }
}

/// 凭据状态（给前端看，脱敏）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub platform: String,
    pub logged_in: bool,
    /// 已脱敏的账号回显
    pub summary: String,
    /// 需要填哪些字段（前端据此渲染输入框）
    pub required_fields: Vec<CredentialField>,
    /// 登录后能解锁什么
    pub unlock_hint: String,
    /// 手动获取凭据的步骤（前端逐步展示，不硬编码在 UI 里）
    pub steps: Vec<CredentialStep>,
    /// 需要打开的平台网页（前端提供「打开登录页」按钮）
    pub login_url: String,
    /// 补充说明（提醒、注意事项）
    pub note: String,
    /// 系统凭据库不可用时的原因（此时只能本次会话内有效）
    #[serde(default)]
    pub vault_error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialField {
    pub key: String,
    pub label: String,
    pub placeholder: String,
    pub secret: bool,
}

/// 每个平台要求哪些字段（前端渲染 + 服务端校验共用一份定义）
pub fn field_spec(platform: &str) -> Vec<CredentialField> {
    let f = |k: &str, l: &str, p: &str, secret: bool| CredentialField {
        key: k.into(),
        label: l.into(),
        placeholder: p.into(),
        secret,
    };
    match platform {
        "netease" => vec![f(
            "cookie",
            "Cookie",
            "MUSIC_U=xxxx（浏览器 F12 → Application → Cookies 里复制）",
            true,
        )],
        "kugou" => vec![
            f("token", "Token", "从酷狗网页 Cookie 里的 token", true),
            f("userid", "用户 ID", "Cookie 里的 userid", false),
        ],
        "qqmusic" => vec![
            f("uin", "QQ 号", "例如 123456789", false),
            f("authst", "authst", "Cookie 里的 qm_keyst", true),
        ],
        _ => vec![f("cookie", "Cookie", "整串 Cookie", true)],
    }
}

/// 一条获取步骤。前端按序号渲染成清单。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStep {
    /// 主文案
    pub text: String,
    /// 需要用户照抄的键名（高亮显示，如 `MUSIC_U`），没有则空
    #[serde(default)]
    pub key: String,
}

fn step(text: &str) -> CredentialStep {
    CredentialStep {
        text: text.to_string(),
        key: String::new(),
    }
}

fn step_key(text: &str, key: &str) -> CredentialStep {
    CredentialStep {
        text: text.to_string(),
        key: key.to_string(),
    }
}

/// 各平台的登录页地址（前端「打开登录页」按钮用系统浏览器打开）
pub fn login_url(platform: &str) -> &'static str {
    match platform {
        "netease" => "https://music.163.com/#/login",
        "kugou" => "https://www.kugou.com/",
        "qqmusic" => "https://y.qq.com/",
        _ => "",
    }
}

fn note_of(platform: &str) -> &'static str {
    match platform {
        "netease" => "Cookie 有效期通常几个月。若之后拿不到会员音质，重新复制一次即可。",
        "kugou" => "只需要 token 和 userid 两项，其余 Cookie 不必复制。",
        "qqmusic" => "authst 等同密码，切勿截图或分享。uin 是你的 QQ 号。",
        _ => "",
    }
}

/// 手动获取凭据的步骤。
///
/// 写成数据而不是前端硬编码：平台页面结构会变，改这里一处就够，
/// 不用动 UI 组件。
pub fn steps_spec(platform: &str) -> Vec<CredentialStep> {
    match platform {
        "netease" => vec![
            step("用系统浏览器打开网易云音乐网页版，扫码或输入账号登录"),
            step("登录成功后，按 F12 打开开发者工具"),
            step("切到 Application（应用）标签 → 左侧 Cookies → https://music.163.com"),
            step_key("在列表里找到名为 MUSIC_U 的那一行，双击 Value 全选并复制", "MUSIC_U"),
            step("回到这里粘贴到下方 Cookie 输入框（只填值即可，写成 MUSIC_U=值 也行）"),
        ],
        "kugou" => vec![
            step("用系统浏览器打开酷狗音乐网页版并登录"),
            step("按 F12 打开开发者工具 → Application（应用）→ Cookies"),
            step_key("找到 token 这一行，复制它的 Value", "token"),
            step_key("再找到 userid 这一行，复制它的 Value", "userid"),
            step("把两个值分别粘贴到下方对应输入框"),
        ],
        "qqmusic" => vec![
            step("用系统浏览器打开 QQ 音乐网页版，用 QQ 或微信扫码登录"),
            step("登录成功后，按 F12 打开开发者工具"),
            step("切到 Application（应用）标签 → 左侧 Cookies → https://y.qq.com"),
            step_key("找到 qm_keyst 这一行，复制它的 Value（这是一长串字符）", "qm_keyst"),
            step("回到这里，authst 填刚才复制的值；uin 填你的 QQ 号（也可以从名为 uin 的 Cookie 里复制）"),
        ],
        _ => vec![
            step("在该平台网页版登录"),
            step("按 F12 → Application → Cookies，复制登录态 Cookie"),
        ],
    }
}

pub fn unlock_hint(platform: &str) -> String {
    match platform {
        "netease" => "登录后可获取会员曲目的无损音质".into(),
        "kugou" => "登录后可下载需付费/VIP 的曲目".into(),
        "qqmusic" => "登录后才能拿到音频直链（否则仅歌词）".into(),
        _ => "登录后可获取更高音质".into(),
    }
}

// ---------------------------------------------------------------- 存储

/// 凭据存储：内存缓存 + 系统凭据管理器持久化。
pub struct CredentialStore {
    cache: Mutex<HashMap<String, PlatformCredential>>,
    /// 系统凭据库不可用时记下原因（例如 Linux 无 libsecret）
    vault_error: Mutex<String>,
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore {
    pub fn new() -> Self {
        let store = Self {
            cache: Mutex::new(HashMap::new()),
            vault_error: Mutex::new(String::new()),
        };
        store.load_all();
        store
    }

    fn entry(platform: &str) -> Option<keyring::Entry> {
        match keyring::Entry::new(SERVICE, platform) {
            Ok(e) => Some(e),
            Err(e) => {
                crate::logger::log(&format!("[cred] 打开凭据库失败 {platform}: {e}"));
                None
            }
        }
    }

    /// 启动时把已保存的凭据读进内存
    fn load_all(&self) {
        for platform in ["netease", "kugou", "qqmusic"] {
            let Some(entry) = Self::entry(platform) else {
                *self.vault_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    "系统凭据管理器不可用，登录状态仅本次运行有效".into();
                continue;
            };
            match entry.get_password() {
                Ok(json) => match serde_json::from_str::<PlatformCredential>(&json) {
                    Ok(cred) if !cred.is_empty() => {
                        crate::logger::log(&format!(
                            "[cred] 已载入 {platform} 凭据（{} 项）",
                            cred.fields.len()
                        ));
                        self.cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(platform.to_string(), cred);
                    }
                    Ok(_) => {}
                    Err(e) => crate::logger::log(&format!("[cred] {platform} 凭据解析失败: {e}")),
                },
                Err(keyring::Error::NoEntry) => {}
                Err(e) => {
                    crate::logger::log(&format!("[cred] 读取 {platform} 凭据失败: {e}"));
                }
            }
        }
    }

    /// 保存并缓存。写系统凭据库失败时**仍然缓存**（本次会话能用）。
    pub fn save(&self, cred: PlatformCredential) -> Result<(), String> {
        if cred.platform.trim().is_empty() {
            return Err("平台不能为空".into());
        }
        let platform = cred.platform.clone();
        let json = serde_json::to_string(&cred).map_err(|e| e.to_string())?;

        let mut vault_ok = true;
        match Self::entry(&platform) {
            Some(entry) => {
                if let Err(e) = entry.set_password(&json) {
                    vault_ok = false;
                    crate::logger::log(&format!("[cred] 写入凭据库失败 {platform}: {e}"));
                }
            }
            None => vault_ok = false,
        }

        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(platform.clone(), cred);

        if vault_ok {
            *self.vault_error.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
            Ok(())
        } else {
            *self.vault_error.lock().unwrap_or_else(|e| e.into_inner()) =
                "系统凭据管理器不可用，本次登录仅当前运行有效".into();
            // 不返回 Err：内存里已经可用，让功能先跑起来
            Ok(())
        }
    }

    pub fn clear(&self, platform: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(platform);
        if let Some(entry) = Self::entry(platform) {
            match entry.delete_credential() {
                Ok(_) | Err(keyring::Error::NoEntry) => {}
                Err(e) => crate::logger::log(&format!("[cred] 删除 {platform} 凭据失败: {e}")),
            }
        }
    }

    pub fn get(&self, platform: &str) -> Option<PlatformCredential> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(platform)
            .cloned()
            .filter(|c| !c.is_empty())
    }

    /// 全部已登录的凭据（给搜索/解析用；未登录的平台不出现）
    pub fn all(&self) -> Vec<PlatformCredential> {
        ["netease", "kugou", "qqmusic"]
            .into_iter()
            .filter_map(|p| self.get(p))
            .collect()
    }

    pub fn status(&self, platform: &str) -> CredentialStatus {
        let cred = self.get(platform);
        let logged_in = cred.as_ref().map(|c| !c.is_empty()).unwrap_or(false);
        CredentialStatus {
            platform: platform.to_string(),
            logged_in,
            summary: cred
                .as_ref()
                .map(|c| c.masked_summary())
                .unwrap_or_else(|| "未登录".into()),
            required_fields: field_spec(platform),
            unlock_hint: unlock_hint(platform),
            steps: steps_spec(platform),
            login_url: login_url(platform).to_string(),
            note: note_of(platform).to_string(),
            vault_error: self
                .vault_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    pub fn all_status(&self) -> Vec<CredentialStatus> {
        ["netease", "kugou", "qqmusic"]
            .into_iter()
            .map(|p| self.status(p))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_header_per_platform() {
        let n = PlatformCredential::new("netease").with("MUSIC_U", "abc");
        assert_eq!(n.cookie_header().as_deref(), Some("MUSIC_U=abc; os=pc"));

        let q = PlatformCredential::new("qqmusic")
            .with("uin", "123")
            .with("authst", "xyz");
        assert_eq!(q.cookie_header().as_deref(), Some("uin=123; qm_keyst=xyz"));

        let k = PlatformCredential::new("kugou")
            .with("token", "t")
            .with("userid", "9");
        assert_eq!(k.cookie_header().as_deref(), Some("token=t; userid=9; KugooID=9"));
    }

    #[test]
    fn empty_credential_has_no_header() {
        assert!(PlatformCredential::new("qqmusic").cookie_header().is_none());
        assert!(PlatformCredential::new("qqmusic").with("uin", "  ").is_empty());
    }

    #[test]
    fn summary_masks_account() {
        let mut c = PlatformCredential::new("qqmusic").with("uin", "1");
        c.account = "123456789".into();
        assert!(c.masked_summary().contains("12"));
        assert!(!c.masked_summary().contains("3456789"));
    }

    #[test]
    fn field_spec_covers_platforms() {
        for p in ["netease", "kugou", "qqmusic"] {
            assert!(!field_spec(p).is_empty(), "{p} 应有字段定义");
        }
    }
}

#[cfg(test)]
mod step_tests {
    use super::*;

    #[test]
    fn every_platform_has_steps_and_url() {
        for p in ["netease", "kugou", "qqmusic"] {
            let steps = steps_spec(p);
            assert!(steps.len() >= 3, "{p} 应有完整步骤");
            assert!(!login_url(p).is_empty(), "{p} 应有登录页地址");
            assert!(!note_of(p).is_empty(), "{p} 应有提醒");
            // 必须至少有一条指引用户复制具体键名
            assert!(
                steps.iter().any(|s| !s.key.is_empty()),
                "{p} 应指明要复制哪个键"
            );
        }
    }

    #[test]
    fn netease_accepts_bare_value_or_full_pair() {
        let bare = PlatformCredential::new("netease").with("MUSIC_U", "abc123");
        assert_eq!(bare.cookie_header().as_deref(), Some("MUSIC_U=abc123; os=pc"));

        let full = PlatformCredential::new("netease").with("MUSIC_U", "MUSIC_U=xyz789");
        assert_eq!(full.cookie_header().as_deref(), Some("MUSIC_U=xyz789; os=pc"));
    }
}
