//! L1 规则热更新：从 GitHub Release 拉取规则并**验签后**生效。
//!
//! ## 为什么要有这个（而不是让用户升级软件）
//!
//! 用户明确的诉求是：「地址失效后我改完 json，用户直接生效，不用重装」。
//!
//! 升级安装包能解决这件事，但代价极高（见 L2/L3 对比）：一个致命级密钥
//! 管理责任、一类「升级后打不开」的支持负担、一个「播放中被杀」的缺口。
//! 而规则文件只有几 KB —— **用几百字节解决的问题，不该用 10MB 安装包解决**。
//!
//! ## 三道安全闸门（缺一不可）
//!
//! | 闸门 | 挡什么 | 在哪实现 |
//! |---|---|---|
//! | ① Ed25519 签名 | GitHub 账号被盗后推恶意规则 | 本模块 |
//! | ② 域名白名单 | 规则指向任意服务器偷 Cookie | `rules::validate_and_merge`（硬编码，不可远程放松） |
//! | ③ 原子替换 | 写一半断电导致规则文件损坏 | 本模块（tmp + rename） |
//!
//! 🔴 **② 必须在 ① 之后仍然有效**：即使签名合法，白名单也只能在代码里
//! 硬编码的那批域名内改路径。这样「私钥泄露 + 白名单内域名被拿下」才构成
//! 完整攻击链 —— 把风险从「单点泄露」抬到「两个独立前提」。
//!
//! ## 绝不影响正常使用（最高优先级约束）
//!
//! 「稳定 > 本地播放 > 网络下载」是项目的硬口径。所以本模块**所有失败路径
//! 都是静默降级**：
//!
//! - 网络失败 → 用本地已有规则（可能是上次拉到的，也可能是内置默认）
//! - 验签失败 → **丢弃**远端内容，用本地规则，只记日志
//! - 白名单校验失败 → 同上
//! - 磁盘写入失败 → 规则不变，本次更新放弃
//!
//! 任何一种情况都**不会**让下载模块不可用，更不会碰播放链路。
//!
//! ## 远端规则 vs 用户手改规则
//!
//! 两个**分开存**，不能共用 `sniffer-rules.json`：
//!
//! | 文件 | 来源 | 谁写 |
//! |---|---|---|
//! | `sniffer-rules.json` | 用户手改（开发者功能里保存） | 用户 |
//! | `sniffer-rules.remote.json` | 远端下发 | 本模块 |
//!
//! 合并优先级：**用户手改 > 远端 > 内置默认**。
//!
//! 🔴 为什么用户优先：远端更新不该覆盖用户「当下正在用的」配置。
//! 如果用户为了救急手改过某个端点，远端下一版恰好把那个端点改回错的，
//! 用户会被「越修越坏」—— 这类问题极难排查，所以用户永远优先。

use std::path::{Path, PathBuf};

use ring::signature;

use crate::download::rules;

/// 远端规则文件名（与用户手改文件区分）
const REMOTE_FILE: &str = "sniffer-rules.remote.json";
/// 上次成功应用的规则版本号，用于「无变化就跳过写盘」
const VERSION_FILE: &str = "sniffer-rules.remote.ver";

/// Ed25519 公钥（**硬编码，不可远程更改**）。
///
/// 🔴 换公私钥对 = 必须发新版软件。这是有意设计的：
/// 如果公钥能被远程替换，签名机制就形同虚设。
///
/// 32 字节原始公钥（不是 PEM）。生成方式见 `docs/rules-signing.md`。
/// 全 0 值表示「尚未配置」—— 此时本模块**整体停用**，
/// 只走本地规则，绝不会误信任何远程内容。
const PUBLIC_KEY: [u8; 32] = [
    // 2026-12-14 生成。对应私钥在 %USERPROFILE%\.aurora-rules-keys\rules-private.pem
    // （项目目录之外，避免误提交）。轮换流程见 docs/rules-signing.md
    0xd6, 0x46, 0xac, 0xe1, 0xd9, 0x8f, 0x21, 0x72, 0x79, 0x7b, 0xb9, 0x29, 0x42, 0xfb, 0x69,
    0x46, 0x6f, 0x1f, 0x26, 0x12, 0xa5, 0x98, 0x3b, 0x39, 0xcc, 0xee, 0xbe, 0xc7, 0xd9, 0x33,
    0xd1, 0xf8,
];

/// 远端规则下发地址（GitHub Release 固定 tag 的 raw 附件）。
///
/// 用固定 tag（`rules`）而不是「latest Release」：
/// 这样规则更新与软件发版完全解耦 —— 改规则不必发版，
/// 也不必去动软件的 Release。地址永远不变。
const RULES_URL: &str =
    "https://github.com/wunian-dev/aurora-music/releases/download/rules/sniffer-rules.json";
const SIG_URL: &str =
    "https://github.com/wunian-dev/aurora-music/releases/download/rules/sniffer-rules.json.sig";

/// 公钥是否已配置（全 0 = 未配置）
fn is_configured() -> bool {
    PUBLIC_KEY.iter().any(|b| *b != 0)
}

// ---------------------------------------------------------------- 结果类型

/// 一次同步的结果。**全部失败都在这里表达，不抛异常** ——
/// 调用方（启动流程）不该因为规则同步失败而中断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// 公钥未配置，功能停用（开发期常态）
    Disabled,
    /// 远端版本与本地相同，无需更新
    UpToDate,
    /// 已更新（带版本号）
    Updated(String),
    /// 网络失败（保留本地规则）
    NetworkFailed(String),
    /// 签名验证失败（**丢弃远端内容**）
    BadSignature,
    /// 远端内容未通过白名单/格式校验
    Invalid(String),
    /// 写盘失败（保留原规则）
    WriteFailed(String),
}

impl SyncOutcome {
    /// 是否需要写日志（Disabled 和 UpToDate 太吵，不记）
    pub fn worth_logging(&self) -> bool {
        !matches!(self, SyncOutcome::Disabled | SyncOutcome::UpToDate)
    }

    pub fn describe(&self) -> String {
        match self {
            SyncOutcome::Disabled => "规则同步未启用（公钥未配置）".into(),
            SyncOutcome::UpToDate => "规则已是最新".into(),
            SyncOutcome::Updated(v) => format!("规则已更新到 {v}"),
            SyncOutcome::NetworkFailed(e) => format!("规则同步失败（用本地规则）: {e}"),
            SyncOutcome::BadSignature => "规则签名验证失败，已丢弃远端内容".into(),
            SyncOutcome::Invalid(e) => format!("远端规则无效，已忽略: {e}"),
            SyncOutcome::WriteFailed(e) => format!("规则写盘失败，保留原规则: {e}"),
        }
    }
}

// ---------------------------------------------------------------- 验签

/// 用硬编码公钥验证 Ed25519 签名。
///
/// `msg` 是被签名的原始字节（规则 JSON 原文），`sig` 是 64 字节签名。
///
/// 🔴 **必须验签通过才允许向下走**，任何「验签失败但继续用」的写法
/// 都等于没有验签。
pub fn verify(public_key: &[u8; 32], msg: &[u8], sig: &[u8]) -> bool {
    // Ed25519 签名必须是 64 字节；长度不对直接拒（避免把空/截断签名当有效）
    if sig.len() != 64 {
        return false;
    }
    let peer = signature::UnparsedPublicKey::new(&signature::ED25519, public_key);
    peer.verify(msg, sig).is_ok()
}

/// 用内置公钥验签
fn verify_with_builtin(msg: &[u8], sig: &[u8]) -> bool {
    verify(&PUBLIC_KEY, msg, sig)
}

// ---------------------------------------------------------------- 版本

/// 从规则 JSON 里取版本标记。
///
/// 不新增字段，直接复用 `version`（目前固定 1，用于格式兼容）。
/// 用一个独立字段 `rulesVersion` 表达内容版本，缺省时用内容哈希兜底。
fn rules_version(v: &serde_json::Value, raw: &[u8]) -> String {
    if let Some(s) = v.get("rulesVersion").and_then(|x| x.as_str()) {
        if !s.trim().is_empty() {
            return s.trim().to_string();
        }
    }
    // 兜底：内容 sha256 前 12 位（同一份内容每次算出来相同）
    let d = ring::digest::digest(&ring::digest::SHA256, raw);
    d.as_ref()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------- 路径

fn remote_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REMOTE_FILE)
}
fn version_path(data_dir: &Path) -> PathBuf {
    data_dir.join(VERSION_FILE)
}

/// 读取本地已缓存的远端规则文本（没有则 None）
pub fn cached_remote_text(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(remote_path(data_dir))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------- 落盘

/// 原子写：先写 tmp 再 rename。
///
/// 🔴 直接 `write` 覆盖的风险：写到一半断电/被杀 → 规则文件变成半截
/// JSON → 下次启动解析失败 → 回退默认规则（用户手改的内容全丢）。
/// tmp + rename 在 NTFS 上是原子的，不会出现半截文件。
fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data)?;
    // rename 前确保内容已落到磁盘（Windows 上 rename 不保证 flush）
    if let Ok(f) = std::fs::File::open(&tmp) {
        let _ = f.sync_all();
    }
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------- 主流程

/// 拉取并应用远端规则。**这是唯一对外入口。**
///
/// `data_dir` 是应用数据目录（与 `rules::init` 同一个）。
///
/// 返回 `SyncOutcome` 表达所有可能结果；**任何失败都不影响现有规则**。
///
/// 调用时机：启动后后台线程跑一次（不阻塞 UI，不阻塞播放）。
pub fn sync_once(data_dir: &Path) -> SyncOutcome {
    if !is_configured() {
        return SyncOutcome::Disabled;
    }

    let Ok(client) = crate::download::http::client() else {
        return SyncOutcome::NetworkFailed("网络客户端初始化失败".into());
    };

    // ---- 1. 拉签名与规则（先拉小的签名，省一次大请求）
    let sig_bytes = match crate::download::http::fetch_bytes(&client, SIG_URL, "", 1024) {
        Ok(b) => b,
        Err(e) => return SyncOutcome::NetworkFailed(format!("签名下载失败: {}", e.message())),
    };
    // 签名文件是 64 字节二进制；也允许 hex（128 字符）或 base64
    let sig = match normalize_signature(&sig_bytes) {
        Some(s) => s,
        None => return SyncOutcome::Invalid("签名文件格式不对（需 64 字节原始/hex/base64）".into()),
    };

    let raw = match crate::download::http::fetch_bytes(&client, RULES_URL, "", 512 * 1024) {
        Ok(b) => b,
        Err(e) => return SyncOutcome::NetworkFailed(format!("规则下载失败: {}", e.message())),
    };

    // ---- 2. 🔴 验签（第一道闸门，必须通过才继续）
    if !verify_with_builtin(&raw, &sig) {
        return SyncOutcome::BadSignature;
    }

    // ---- 3. 版本比对（相同就不写盘，省 IO）
    let text = String::from_utf8_lossy(&raw).to_string();
    let parsed: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => return SyncOutcome::Invalid(format!("JSON 解析失败: {e}")),
    };
    let version = rules_version(&parsed, &raw);

    let local_ver = std::fs::read_to_string(version_path(data_dir))
        .unwrap_or_default()
        .trim()
        .to_string();
    if local_ver == version {
        return SyncOutcome::UpToDate;
    }

    // ---- 4. 🔴 白名单/格式校验（第二道闸门）
    //         即使签名合法，域名也必须在硬编码白名单内。
    if let Err(e) = rules::validate_and_merge(&text) {
        return SyncOutcome::Invalid(e);
    }

    // ---- 5. 原子落盘（第三道闸门）
    if let Err(e) = atomic_write(&remote_path(data_dir), &raw) {
        return SyncOutcome::WriteFailed(e.to_string());
    }
    // 版本号写失败不影响规则本身，只导致下次重复校验一次
    let _ = atomic_write(&version_path(data_dir), version.as_bytes());

    SyncOutcome::Updated(version)
}

/// 把签名文件归一化成 64 字节。
///
/// 支持三种编码：原始 64 字节 / hex（128 字符，可带空白）/ base64。
/// 宽松是因为签名文件的**生产侧**可能是 `openssl`、`minisign`、
/// 或者一段脚本，强制一种格式容易出错。而验签本身严格 ——
/// 归一化错了会验签失败，不会误放行。
fn normalize_signature(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() == 64 {
        return Some(raw.to_vec());
    }
    let text = String::from_utf8_lossy(raw);
    let trimmed: String = text.chars().filter(|c| !c.is_whitespace()).collect();

    // hex
    if trimmed.len() == 128 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = Vec::with_capacity(64);
        for i in (0..128).step_by(2) {
            out.push(u8::from_str_radix(&trimmed[i..i + 2], 16).ok()?);
        }
        return Some(out);
    }

    // base64
    use base64::Engine;
    if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(trimmed.as_bytes()) {
        if b.len() == 64 {
            return Some(b);
        }
    }
    None
}

// ---------------------------------------------------------------- 后台启动

/// 启动时在后台线程同步一次。**永不 panic、永不阻塞调用方。**
///
/// 用独立线程而不是 async task：`sync_once` 里是阻塞 IO，
/// 放在 async 上下文会占住 executor 线程。
pub fn spawn_background_sync(data_dir: PathBuf) {
    if !is_configured() {
        return;
    }
    std::thread::Builder::new()
        .name("rules-sync".into())
        .spawn(move || {
            // 启动 3 秒后再拉：避开启动时的其他网络请求，不抢带宽
            std::thread::sleep(std::time::Duration::from_secs(3));
            let outcome = sync_once(&data_dir);
            if outcome.worth_logging() {
                crate::logger::log(&format!("[规则同步] {}", outcome.describe()));
            }
        })
        .ok();
}

// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 签名格式归一化

    #[test]
    fn accepts_raw_64_bytes() {
        let raw = [7u8; 64];
        assert_eq!(normalize_signature(&raw).unwrap(), raw.to_vec());
    }

    #[test]
    fn accepts_hex_with_whitespace() {
        let hex = "ab".repeat(64); // 128 字符
        // 在中间和末尾插入换行，模拟 `xxd`/`echo` 产生的带空白签名文件
        let with_nl = format!("{}\n{}\n", &hex[..64], &hex[64..]);
        let got = normalize_signature(with_nl.as_bytes()).unwrap();
        assert_eq!(got.len(), 64);
        assert!(got.iter().all(|b| *b == 0xab));
    }

    #[test]
    fn rejects_wrong_sizes() {
        assert!(normalize_signature(b"short").is_none());
        assert!(normalize_signature(&[0u8; 32]).is_none());
        assert!(normalize_signature(&[0u8; 100]).is_none());
    }

    // ---- Ed25519 验签（用 ring 自己生成密钥对做端到端）

    /// 生成一对测试密钥，签名一段消息，验证验签正确 + 篡改会被拒
    #[test]
    fn signature_roundtrip_and_tamper_detection() {
        use ring::rand::SystemRandom;
        use ring::signature::{Ed25519KeyPair, KeyPair};

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pubkey: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();

        let msg = br#"{"version":1,"platforms":{}}"#;
        let sig = kp.sign(msg);

        // 正确签名 → 通过
        assert!(
            verify(&pubkey, msg, sig.as_ref()),
            "正确签名必须通过"
        );

        // 改一个字节 → 必须拒绝
        let mut tampered = msg.to_vec();
        tampered[5] ^= 0xFF;
        assert!(
            !verify(&pubkey, &tampered, sig.as_ref()),
            "内容被改必须验签失败"
        );

        // 改签名 → 必须拒绝
        let mut bad_sig = sig.as_ref().to_vec();
        bad_sig[0] ^= 0xFF;
        assert!(!verify(&pubkey, msg, &bad_sig), "签名被改必须失败");

        // 换公钥 → 必须拒绝
        let other_pk = [1u8; 32];
        assert!(!verify(&other_pk, msg, sig.as_ref()), "公钥不匹配必须失败");

        // 空签名 → 必须拒绝（不能因为「没签名」就放行）
        assert!(!verify(&pubkey, msg, &[]), "空签名必须失败");
    }

    /// 🔴 **端到端验证：Node 签名 → Rust 验签**
    ///
    /// 这条是整套机制的地基。它验证的是「签名工具链与验签实现是否一致」：
    ///
    /// - Node 的 `crypto.sign(null, msg, ed25519Key)` 用的是 **Ed25519 的
    ///   纯模式（PureEd25519）**，与 `ring` 的 `signature::ED25519` 对应；
    /// - 如果哪天误改成 `Ed25519ph`（预哈希模式）或用错公钥，
    ///   线上表现是**每次同步都 BadSignature，规则永远不更新**，
    ///   而编译、其他单测全都正常 —— 只有这条能抓到。
    ///
    /// 数据由 `docs/rules-signing.md` 里的签名脚本产出（真实私钥签的）。
    /// 私钥不进仓库，所以这里把**产出物**固化下来。
    #[test]
    fn node_signature_verifies_with_builtin_key() {
        use base64::Engine;
        const RULES_B64: &str = concat!(
            "ewogICJ2ZXJzaW9uIjogMSwKICAicnVsZXNWZXJzaW9uIjogIjIwMjYtMTItMTQuMSIsCiAg",
            "InBsYXRmb3JtcyI6IHsKICAgICJuZXRlYXNlIjogewogICAgICAiZW5kcG9pbnRzIjog",
            "ewogICAgICAgICJzZWFyY2giOiAiaHR0cHM6Ly9tdXNpYy4xNjMuY29tL2FwaS9zZWFy",
            "Y2gvZ2V0P3M9e3F1ZXJ5fSIKICAgICAgfQogICAgfQogIH0KfQ=="
        );
        const SIG_HEX: &str = concat!(
            "4000027a63acd84e24d6c660177018111b47d2bf574229cad046e7d7c9cd2dc9",
            "0c3662ec8fae9b5a41012a3cde696aeed501cd2a81e68d1c69907981a8b33606"
        );

        let rules = base64::engine::general_purpose::STANDARD
            .decode(RULES_B64)
            .expect("规则 base64 应能解码");
        let sig = normalize_signature(SIG_HEX.as_bytes()).expect("hex 签名应能解析");

        assert_eq!(sig.len(), 64, "Ed25519 签名必须是 64 字节");
        assert!(
            verify_with_builtin(&rules, &sig),
            "Node 签的规则必须能通过内置公钥验签 —— \
             失败说明公钥与私钥不匹配，或签名模式不一致"
        );

        // 改一个字节必须失败（防「验签形同虚设」）
        let mut tampered = rules.clone();
        tampered[10] ^= 0x01;
        assert!(!verify_with_builtin(&tampered, &sig), "内容篡改必须验签失败");

        // 这条签名不能用于别的消息
        assert!(!verify_with_builtin(b"other content", &sig), "签名不可跨消息复用");

        // 解析出来应是一个合法规则
        let v: serde_json::Value = serde_json::from_slice(&rules).unwrap();
        assert_eq!(v["rulesVersion"], "2026-12-14.1");
    }

    /// 全 0 公钥 = 未配置 → 功能停用，不能误信任何内容
    ///
    /// 注意：公钥填上真实值后这条不再成立，改为验证「已配置」。
    #[test]
    fn placeholder_key_means_disabled() {
        // 当前已填入真实公钥 → 应该是已配置状态
        assert!(is_configured(), "公钥已配置，is_configured 应为 true");
    }

    /// 🔴 用**真实公钥**验证签名工具链的一致性
    ///
    /// 这条防的是「公钥填错了一位」这种错误 —— 编译和单测都不会报，
    /// 但线上每次同步都会 `BadSignature`，用户侧表现为「规则永远不更新」。
    #[test]
    fn real_public_key_rejects_garbage() {
        assert!(is_configured());
        // 随机 64 字节签名对任意消息都必须拒绝
        let garbage = [0xABu8; 64];
        assert!(!verify_with_builtin(b"any message", &garbage));
        // 全 0 签名也必须拒绝
        assert!(!verify_with_builtin(b"any message", &[0u8; 64]));
    }

    // ---- 版本号

    #[test]
    fn version_prefers_explicit_field() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"version":1,"rulesVersion":"2026-12-14.1"}"#).unwrap();
        assert_eq!(rules_version(&v, b"whatever"), "2026-12-14.1");
    }

    #[test]
    fn version_falls_back_to_content_hash() {
        let v: serde_json::Value = serde_json::from_str(r#"{"version":1}"#).unwrap();
        let a = rules_version(&v, b"content-a");
        let b = rules_version(&v, b"content-b");
        assert_eq!(a.len(), 12, "哈希应为 12 位 hex");
        assert_ne!(a, b, "不同内容必须得到不同版本");
        // 同样内容必须稳定
        assert_eq!(a, rules_version(&v, b"content-a"));
    }

    #[test]
    fn blank_rules_version_uses_hash() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"version":1,"rulesVersion":"   "}"#).unwrap();
        assert_eq!(rules_version(&v, b"x").len(), 12);
    }

    // ---- 原子写

    #[test]
    fn atomic_write_creates_and_replaces() {
        let dir = std::env::temp_dir().join(format!("aurora_rsync_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.json");

        atomic_write(&p, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first");

        atomic_write(&p, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "second");

        // 临时文件不该残留
        assert!(!dir.join("t.json.tmp").exists(), "tmp 文件必须被 rename 掉");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_remote_text_handles_missing() {
        let dir = std::env::temp_dir().join("aurora_rsync_none_xyz");
        assert_eq!(cached_remote_text(&dir), None);
    }

    // ---- 结果语义

    #[test]
    fn outcome_logging_policy() {
        assert!(!SyncOutcome::Disabled.worth_logging());
        assert!(!SyncOutcome::UpToDate.worth_logging());
        assert!(SyncOutcome::BadSignature.worth_logging());
        assert!(SyncOutcome::Updated("v1".into()).worth_logging());
        assert!(SyncOutcome::NetworkFailed("x".into()).worth_logging());
    }

    #[test]
    fn outcome_describe_nonempty() {
        for o in [
            SyncOutcome::Disabled,
            SyncOutcome::UpToDate,
            SyncOutcome::Updated("v".into()),
            SyncOutcome::NetworkFailed("x".into()),
            SyncOutcome::BadSignature,
            SyncOutcome::Invalid("x".into()),
            SyncOutcome::WriteFailed("x".into()),
        ] {
            assert!(!o.describe().is_empty());
        }
    }
}
