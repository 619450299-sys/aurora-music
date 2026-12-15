#!/usr/bin/env node
/**
 * 打包前重置本机「听歌成就」数据（防止开发时调试出的成就被误带进发布包）。
 *
 * 为什么需要：
 *   - 开发时为了看动画/红点，会往 `%APPDATA%/<identifier>/achievements.json` 里灌数据；
 *   - 这些数据虽然不在安装包内（安装包只含程序文件），但如果写进仓库/被打包脚本带出去、
 *     或者开发机再把数据文件夹当模板拷贝，就会污染用户体验；
 *   - 所以每次 `tauri:build` 之前都清掉，保证出包时是干净状态。
 *
 * 清理范围（只删成就相关，不碰其他数据）：
 *   - `%APPDATA%/<identifier>/achievements.json`
 *   - `%APPDATA%/<identifier>/achievements.json.*`（如 .bak-* 备份）
 *   - 本仓库内若误放了 achievements.json（`release/`、`dist/`、仓库根、`src-tauri/`）也一并删掉
 *
 * 用法：node scripts/reset-achievements.mjs
 */
import { existsSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { homedir } from "node:os";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

/** 从 tauri.conf.json 读 identifier（默认 com.fiveyears.auroramusic） */
function readIdentifier() {
  try {
    const conf = JSON.parse(readFileSync(join(ROOT, "src-tauri/tauri.conf.json"), "utf8"));
    return String(conf.identifier ?? "com.fiveyears.auroramusic");
  } catch {
    return "com.fiveyears.auroramusic";
  }
}

function appDataRoots(identifier) {
  const roots = [];
  if (process.platform === "win32") {
    if (process.env.APPDATA) roots.push(join(process.env.APPDATA, identifier));
  } else if (process.platform === "darwin") {
    roots.push(join(homedir(), "Library", "Application Support", identifier));
  } else {
    if (process.env.XDG_DATA_HOME) roots.push(join(process.env.XDG_DATA_HOME, identifier));
    roots.push(join(homedir(), ".local", "share", identifier));
  }
  return roots;
}

/** 删掉某个目录下所有 achievements.json*（不删目录本身、不删别的文件） */
function cleanDir(dir) {
  if (!existsSync(dir)) return 0;
  let removed = 0;
  for (const name of readdirSync(dir)) {
    if (name === "achievements.json" || name.startsWith("achievements.json.")) {
      rmSync(join(dir, name), { force: true });
      removed++;
      console.log(`  已删除 ${join(dir, name)}`);
    }
  }
  return removed;
}

const identifier = readIdentifier();
let total = 0;

console.log(`[reset-achievements] 应用标识: ${identifier}`);
for (const dir of appDataRoots(identifier)) {
  total += cleanDir(dir);
}

// 仓库内误放的数据文件（防误打包）：只查固定几处，不做全盘扫描
for (const dir of [ROOT, join(ROOT, "release"), join(ROOT, "dist"), join(ROOT, "src-tauri")]) {
  total += cleanDir(dir);
}

if (total === 0) console.log("  没有找到成就数据文件（已是干净状态）");
else console.log(`✅ 已清理 ${total} 个成就数据文件`);
