# 规则签名与发布（L1 热更新操作手册）

> 这份文档只讲**怎么生成密钥、怎么发规则**。机制设计看
> `src-tauri/src/download/rulesync.rs` 的模块注释。

---

## 一、一次性准备：生成 Ed25519 密钥对

任选一种方式。**私钥绝对不要提交进仓库，也不要放进 GitHub Secrets 之外的任何地方。**

### 方式 A：用 Node（已有环境，最省事）

```bash
node -e "
const crypto = require('crypto');
const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
// 私钥（PKCS8，PEM）—— 保存到安全位置
console.log('=== PRIVATE (base64 PKCS8) ===');
console.log(privateKey.export({ type: 'pkcs8', format: 'der' }).toString('base64'));
// 公钥（raw 32 字节 hex）—— 填进代码
const raw = publicKey.export({ type: 'spki', format: 'der' }).slice(-32);
console.log('=== PUBLIC (32 bytes hex) ===');
console.log(raw.toString('hex'));
"
```

### 方式 B：用 openssl

```bash
openssl genpkey -algorithm ed25519 -out rules-private.pem
# 取 32 字节原始公钥（最后 32 字节）
openssl pkey -in rules-private.pem -pubout -outform DER | tail -c 32 | xxd -p -c 32
```

---

## 二、把公钥填进代码

打开 `src-tauri/src/download/rulesync.rs`，替换 `PUBLIC_KEY`：

```rust
const PUBLIC_KEY: [u8; 32] = [
    0x3a, 0x7f, 0x... // ← 换成上一步输出的 32 个字节
];
```

> ⚠️ **全 0 是占位值**。未替换时 `is_configured()` 返回 `false`，
> 整个同步功能停用（只走本地规则），不会误信任何远程内容。

---

## 三、签一条规则

### 用现成脚本（推荐）

```bash
# 1. 写规则（只写要覆盖的字段，和用户手改的格式一样）
cat > sniffer-rules.json << 'EOF'
{
  "version": 1,
  "rulesVersion": "2026-12-14.1",
  "platforms": {
    "netease": {
      "endpoints": {
        "streamEapi": "https://interface4.music.163.com/eapi/song/enhance/player/url/v1"
      }
    }
  }
}
EOF

# 2. 签名（自动读硬编码公钥做自验，签完立刻告诉你对不对）
node scripts/sign-rules.mjs sniffer-rules.json

# 3. 验证（可选，只验签不需要私钥）
node scripts/sign-rules.mjs sniffer-rules.json --verify

# 4. 只更新版本号再签（省得手改）
node scripts/sign-rules.mjs sniffer-rules.json --bump
```

脚本会做三件额外的事：

- **自动从 `rulesync.rs` 读公钥**做自验 —— 私钥与公钥不匹配会立刻报错，
  不会签出一个用不了的签名
- **拒绝含 Cookie 的规则** —— 防止把 `MUSIC_U` 之类的凭据推到公开仓库
- **校验 JSON 合法性** —— 语法错误在本地就挡住

> 🔴 **`rulesVersion` 一定要改**。同步逻辑靠它判断「有没有变化」；
> 不改则会一直返回 `UpToDate`，远端改了也不生效。
> 用 `--bump` 可以自动改成 `2026-12-14.2` 这种递增格式。

### 手动签名（不想用脚本时）

```bash
node -e "
const crypto = require('crypto');
const fs = require('fs');
const priv = crypto.createPrivateKey(fs.readFileSync(process.argv[1]));
const msg = fs.readFileSync('sniffer-rules.json');
fs.writeFileSync('sniffer-rules.json.sig', crypto.sign(null, msg, priv));
" "$USERPROFILE/.aurora-rules-keys/rules-private.pem"
```

---

## 四、发布到 GitHub Release

用**固定 tag `rules`** 的 Release，与软件发版解耦：

```bash
# 首次创建（之后每次只需要 gh release upload --clobber）
gh release create rules \
  sniffer-rules.json sniffer-rules.json.sig \
  --title "接口规则" \
  --notes "规则单独发版，与软件版本无关"

# 后续更新
gh release upload rules sniffer-rules.json sniffer-rules.json.sig --clobber
```

`rulesync.rs` 里的地址：

```
https://github.com/wunian-dev/aurora-music/releases/download/rules/sniffer-rules.json
https://github.com/wunian-dev/aurora-music/releases/download/rules/sniffer-rules.json.sig
```

> 仓库：`wunian-dev/aurora-music`（已写死在 `rulesync.rs`）。**地址写死在代码里**，这是有意的：
> 如果地址可远程改，攻击者就能把客户端指到自己的服务器。

---

## 五、验证生效

启动软件后看日志（`aurora.log`）：

```
[规则同步] 规则已更新到 2026-12-14.1
```

失败时也会写清楚原因：

```
[规则同步] 规则签名验证失败，已丢弃远端内容
[规则同步] 规则同步失败（用本地规则）: 规则下载失败: 服务器返回 404
```

**不会**因为这些失败而影响播放或下载。

---

## 六、三道闸门（复述，防止误解）

| 闸门 | 位置 | 能挡什么 | 挡不住什么 |
|---|---|---|---|
| Ed25519 验签 | `rulesync::verify` | GitHub 账号被盗后推恶意规则 | 私钥本身泄露 |
| 域名白名单 | `rules::validate_and_merge`（硬编码） | 规则指向任意服务器 | 白名单内域名的路径被滥用 |
| 原子写盘 | `rulesync::atomic_write` | 写一半断电导致规则损坏 | — |

**设计意图**：把「单点泄露」抬升为「两个独立前提同时成立」。
即使私钥泄露，攻击者也只能在白名单域名内改路径。

---

## 七、轮换密钥

私钥泄露时：

1. 生成新密钥对
2. 换 `PUBLIC_KEY`，**发一个新版软件**（旧版仍信旧公钥）
3. 用新私钥重新签一份规则推上去

> 公钥不能远程替换 —— 这是有意的。如果能远程换公钥，
> 签名机制等于没有。
