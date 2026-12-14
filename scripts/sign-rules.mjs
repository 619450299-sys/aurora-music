#!/usr/bin/env node
/**
 * 规则签名工具
 *
 * 用法：
 *   node scripts/sign-rules.mjs <规则文件>              # 签名，产出 .sig
 *   node scripts/sign-rules.mjs <规则文件> --verify     # 用公钥验证已有签名
 *   node scripts/sign-rules.mjs --bump <规则文件>        # 只更新 rulesVersion 再签
 *
 * 私钥位置（默认）：%USERPROFILE%/.aurora-rules-keys/rules-private.pem
 * 可用环境变量 AURORA_RULES_KEY 覆盖。
 *
 * 🔴 私钥**绝不能**提交进仓库。这个脚本也从不去读仓库里的任何私钥。
 */
import { createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";

const KEY_DIR = join(homedir(), ".aurora-rules-keys");
const DEFAULT_KEY = join(KEY_DIR, "rules-private.pem");
const PRIV_PATH = process.env.AURORA_RULES_KEY || DEFAULT_KEY;

/** 从 rulesync.rs 里读硬编码公钥（保证两边永远一致） */
function readBuiltinPublicKey() {
  const rs = readFileSync("src-tauri/src/download/rulesync.rs", "utf8");
  const m = rs.match(/const PUBLIC_KEY: \[u8; 32\] = \[([\s\S]*?)\];/);
  if (!m) throw new Error("没找到 PUBLIC_KEY 定义");
  const bytes = m[1]
    .split("\n")
    .map((l) => l.split("//")[0]) // 去掉行尾注释
    .join(" ")
    .split(",")
    .map((s) => s.trim())
    .filter((s) => /^0x[0-9a-fA-F]{1,2}$/.test(s))
    .map((s) => parseInt(s, 16));
  if (bytes.length !== 32) {
    throw new Error(`PUBLIC_KEY 解析出 ${bytes.length} 字节，应为 32`);
  }
  return Buffer.from(bytes);
}

/** 把 32 字节 raw 公钥包装成 SPKI DER，供 node crypto 使用 */
function rawToSpki(raw) {
  // Ed25519 SPKI 固定前缀（RFC 8410）
  const prefix = Buffer.from("302a300506032b6570032100", "hex");
  return createPublicKey({
    key: Buffer.concat([prefix, raw]),
    format: "der",
    type: "spki",
  });
}

function bumpVersion(jsonText) {
  const v = JSON.parse(jsonText);
  // 版本格式：YYYY-MM-DD.N，同一天多次发布自增 N
  const today = new Date().toISOString().slice(0, 10);
  const cur = String(v.rulesVersion || "");
  const m = cur.match(/^(\d{4}-\d{2}-\d{2})\.(\d+)$/);
  const next = m && m[1] === today ? `${today}.${Number(m[2]) + 1}` : `${today}.1`;
  v.rulesVersion = next;
  return { text: JSON.stringify(v, null, 2), version: next };
}

const args = process.argv.slice(2);
const doVerify = args.includes("--verify");
const doBump = args.includes("--bump");
const file = args.find((a) => !a.startsWith("--"));

if (!file) {
  console.error("用法: node scripts/sign-rules.mjs <规则文件> [--verify] [--bump]");
  process.exit(1);
}
if (!existsSync(file)) {
  console.error(`文件不存在: ${file}`);
  process.exit(1);
}

// ---- 验证模式：只验签，不需要私钥
if (doVerify) {
  const sigPath = `${file}.sig`;
  if (!existsSync(sigPath)) {
    console.error(`签名文件不存在: ${sigPath}`);
    process.exit(1);
  }
  const pub = rawToSpki(readBuiltinPublicKey());
  const ok = verify(null, readFileSync(file), pub, readFileSync(sigPath));
  console.log(ok ? "✅ 签名有效" : "❌ 签名无效（公钥不匹配或内容被改）");
  process.exit(ok ? 0 : 1);
}

// ---- 签名模式：需要私钥
if (!existsSync(PRIV_PATH)) {
  console.error(`私钥不存在: ${PRIV_PATH}`);
  console.error("先按 docs/rules-signing.md 生成密钥对。");
  process.exit(1);
}

let text = readFileSync(file, "utf8");

// 基本检查：必须是合法 JSON，且不能含 Cookie
let parsed;
try {
  parsed = JSON.parse(text);
} catch (e) {
  console.error(`不是合法 JSON: ${e.message}`);
  process.exit(1);
}
if (/MUSIC_U|uin=|qqmusic_key/i.test(text)) {
  console.error("❌ 规则里疑似含 Cookie，拒绝签名（会把用户凭据推到公开仓库）");
  process.exit(1);
}

if (doBump) {
  const r = bumpVersion(text);
  text = r.text;
  writeFileSync(file, text);
  console.log(`rulesVersion → ${r.version}`);
} else if (!parsed.rulesVersion) {
  console.warn(
    "⚠️  没有 rulesVersion 字段，将用内容哈希兜底（内容变了会自动识别）"
  );
}

const priv = createPrivateKey(readFileSync(PRIV_PATH));
const msg = Buffer.from(text, "utf8");
const sig = sign(null, msg, priv);
writeFileSync(`${file}.sig`, sig);

// 立刻用内置公钥自验，避免签出一个用不了的签名
const pub = rawToSpki(readBuiltinPublicKey());
const ok = verify(null, msg, pub, sig);
console.log(`签名已写入 ${file}.sig（${sig.length} 字节）`);
console.log(ok ? "✅ 自验通过（与内置公钥匹配）" : "❌ 自验失败：私钥与内置公钥不匹配！");
process.exit(ok ? 0 : 1);
