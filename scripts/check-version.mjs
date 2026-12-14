#!/usr/bin/env node
/**
 * 版本号一致性检查。
 *
 * ## 为什么需要这个
 *
 * 后端 `CURRENT_VERSION` 用的是 `env!("CARGO_PKG_VERSION")` —— **编译期常量**。
 * 改完 `Cargo.toml` 的 `version` 后，cargo **不认为需要重新编译**
 * （version 字段不影响任何编译单元的内容），于是跳过重链接，
 * 运行的还是旧二进制里的旧版本号。
 *
 * 表现：源码/配置写着 2.0.0，界面底部却显示 1.9.9。
 * 极其隐蔽：`cargo build` 报 Finished、`cargo test` 全绿、git 干净，
 * 唯独实际跑的 exe 是旧的。
 *
 * ## 检查什么
 *
 * 1. `Cargo.toml` / `tauri.conf.json` / `package.json` 三处版本号必须一致
 * 2. 若 `src-tauri/.version-stamp` 记录的版本 ≠ 当前版本 → 提示需要重编译
 *
 * 用法：
 *   node scripts/check-version.mjs          # 纯检查，不一致退出码 1
 *   node scripts/check-version.mjs --fix    # 不一致时自动强制重编译
 */
import { readFileSync, writeFileSync, existsSync, utimesSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync } from "node:child_process";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const STAMP = join(ROOT, "src-tauri/.version-stamp");
const FIX = process.argv.includes("--fix");

const read = (p) => readFileSync(join(ROOT, p), "utf8");
const pick = (text, re) => text.match(re)?.[1]?.trim() ?? null;

// ---- 1. 三处版本号
const versions = {
  "Cargo.toml": pick(read("src-tauri/Cargo.toml"), /^version\s*=\s*"([^"]+)"/m),
  "tauri.conf.json": pick(read("src-tauri/tauri.conf.json"), /"version"\s*:\s*"([^"]+)"/),
  "package.json": pick(read("package.json"), /"version"\s*:\s*"([^"]+)"/),
};

const target = versions["Cargo.toml"];
const mismatched = Object.entries(versions).filter(([, v]) => v !== target);

if (mismatched.length > 0) {
  console.error("❌ 三处版本号不一致：");
  for (const [file, v] of Object.entries(versions)) {
    console.error(`   ${file}: ${v ?? "(读不到)"}`);
  }
  console.error(`\n以 Cargo.toml 的 ${target} 为准，请把其余两处改成一致。`);
  process.exit(1);
}
console.log(`✅ 三处版本号一致: ${target}`);

// ---- 2. 上次构建的版本
const lastBuilt = existsSync(STAMP) ? readFileSync(STAMP, "utf8").trim() : "";

if (lastBuilt && lastBuilt !== target) {
  console.log(`⚠️  上次构建的版本是 ${lastBuilt}，当前是 ${target}`);
  console.log(`   直接启动会显示旧版本号（cargo 不会因 version 变更而重编译）。`);

  if (!FIX) {
    console.log(`   加 --fix 可自动强制重编译。`);
    process.exit(1);
  }

  // 戳 build.rs 让 cargo 失效重编
  const sentinel = join(ROOT, "src-tauri/build.rs");
  if (existsSync(sentinel)) {
    const now = new Date();
    utimesSync(sentinel, now, now);
    console.log(`🔧 已刷新 build.rs 时间戳，强制重新编译…`);
  }
  execFileSync("cargo", ["build"], {
    cwd: join(ROOT, "src-tauri"),
    stdio: "inherit",
  });
  writeFileSync(STAMP, target, "utf8");
  console.log(`✅ 已重编译并记录版本 ${target}`);
} else if (!lastBuilt) {
  // 首次运行，写入当前版本
  writeFileSync(STAMP, target, "utf8");
  console.log(`   已记录当前版本到 .version-stamp`);
}
