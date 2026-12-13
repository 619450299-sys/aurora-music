---
name: tauri-rust-backend-audit
description: Tauri 2 + Rust 后端规范与审查清单。新建任何 Tauri 项目、编写/修改任何 #[tauri::command]、排查界面卡顿/未响应/内存泄漏/状态不同步时，必须先通读本 skill 再动手。覆盖同步/异步命令区分、spawn_blocking、命令注册与契约守护、禁 unwrap、State/Mutex 锁规范、高频轮询无锁化、音频/IO/网络阻塞点识别，并附带一份真实项目的审计案例（P0/P1/P2 分级）可直接对照。
---

# Tauri Rust Backend 规范与审查清单

来源：对「Aurora Music」（Tauri 2 + React + Rust，82 个命令）的全面审计。
分三部分：**① 铁律（写代码前必看）② 审查清单（审核/改代码必跑）③ 实战案例（对照症状）**。

---

## 一、铁律（违反任何一条都会出真实 bug）

### 1. 命令必须区分 sync / async

| 类型 | 何时用 | 示例 |
|---|---|---|
| `pub fn`（同步） | **纯内存操作**，微秒级：读一个原子量、改一个内存标志、组装返回值 | `native_position() -> Option<(u64,u64,bool)>` |
| `pub async fn`（异步） | 任何可能 >1ms 的操作：文件 IO、lofty 标签解析、整个文件解码、网络请求、设备打开 | `get_track_meta`、`import_folder` |

🔴🔴 **Tauri 2 的同步命令跑在 WebView 主线程上。** 这是本项目最贵的 bug：
`native_start` 是 `pub fn`，里面持锁做独占协商（`dec.stop()` 2s ack +
`sleep(300ms)` + WASAPI initialize 2-8s），**主线程被占满 10.3 秒** →
2026-12-11 实测日志：`7.4s` 最后一次 IPC → `17.6s` 才恢复，中间前端一条
IPC 都拿不到。症状：**新开软件点播放就卡、窗口标题显示"未响应"、
进度条停在 00:00、6 秒后弹出"听不到声音"**。

判定：**只要命令体里可能出现 `sleep` / `Mutex::lock()` 等锁 / 设备初始化 /
大文件解析，就必须 `pub async fn` + `spawn_blocking`。**
同步命令只留"读原子量、写标志、投递 channel"这类微秒级操作。

🔴 **同步命令里出现以下关键词 = 违规**：
`std::fs::`、`File::open`、`read_to_string`、`lofty`、`symphonia`、`reqwest`、
`Command::new(...).spawn()`（子进程创建本身也慢）、`thread::sleep`、
`decoder`/`exclusive` 设备协商。

### 2. 耗时操作一律 `spawn_blocking`

```rust
// ✅ 标准写法
#[tauri::command]
pub async fn get_track_meta(path: String) -> Result<TrackMeta, String> {
    tauri::async_runtime::spawn_blocking(move || {
        download::read_track_meta(&path).ok_or_else(|| format!("无法读取标签: {path}"))
    })
    .await
    .map_err(|e| format!("读取任务异常: {e}"))?
}
```

`spawn_blocking` 的 join 失败（panic）必须转成 `Result`，不能用 `unwrap`。

### 3. 命令必须注册，且契约必须有机器守护

- `lib.rs` 的 `generate_handler![]` 必须包含每个命令，漏一个 → 前端 invoke 报
  "command not found"，且**只在运行时暴露**。
- 必须有 `scripts/check-contract.mjs` 之类的脚本：从 Rust 抽
  `#[tauri::command] pub (async )?fn NAME(参数)`，从 `api.ts` 抽
  `invoke("NAME", { 键 })`，双向比对**命令名 + 参数名**（Rust snake_case → 前端 camelCase）。
- 挂进 `npm run build`，破契约 → 退出码 1 → 打包中止。**不能靠人眼。**

### 4. 严禁 `unwrap()` / `expect()`（生产代码）

- 允许：`#[cfg(test)]` 里的测试代码、`OnceLock::set` 这类"逻辑上不可能失败"的初始化。
- 禁止：锁、IO、解析、线程创建、网络。
- `Mutex::lock()` 用 `unwrap_or_else(|e| e.into_inner())` 从中毒恢复，
  而不是 `unwrap()` panic 整个进程。

### 5. State 用 `app.manage`，锁内绝不做 IO

```rust
// ✅ 先快照再释放锁，写盘在锁外
pub fn save_library(&self) {
    let data = { self.library.lock().unwrap_or_else(|e| e.into_inner()).clone() };
    if let Ok(text) = serde_json::to_string_pretty(&data) {
        write_atomic(&self.library_path(), text.as_bytes()); // 锁已释放
    }
}
```

- `app.manage(state)` 后通过 `State<'_, AppState>` 取，**不要**在命令里 `app.state::<T>()` 再 manage 一次。
- 锁的粒度：只包住内存读写，不包住 `sleep` / 网络 / 文件 / 子进程。

### 6. 🔴 高频轮询的命令绝不能拿"会被长操作持有的锁"

**这是本项目最贵的教训。** 一个 100ms 级轮询的
`native_position()` 为了"方便"拿了 `engine().lock()`；而切歌的
`native_play_file()` 也拿同一把锁做设备重建（2-8 秒）。结果：

```
切歌持锁 → 每 100ms 的轮询全部排队 → WebView pending IPC 堆积
       → 界面未响应几秒 + position 停住 → 触发"听不到声音"提示
```

修复模式（**无锁快照**）：状态本来就在 `Arc<DecodeState>` 的原子量里，
启动时发布一次 Arc 到全局 `OnceLock<RwLock<Option<Arc<_>>>>`，
轮询命令直接读原子，完全不碰主锁：

```rust
static LIVE_STATE: OnceLock<RwLock<Option<Arc<DecodeState>>>> = OnceLock::new();

pub fn live_state() -> Option<Arc<DecodeState>> {
    LIVE_STATE.get_or_init(|| RwLock::new(None))
        .read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[tauri::command]
pub fn native_position() -> Option<(u64, u64, bool)> {
    let s = live_state()?;                       // 无引擎锁
    Some((s.position_ms.load(Relaxed), s.duration_ms.load(Relaxed), s.playing.load(Relaxed)))
}
```

**判定规则**：命令被前端 `setInterval` 调用（<1s 间隔）→ 必须无锁，或只拿极短临界区的锁。

### 7. 长操作要么后台化，要么明确"它是主路径"

设备重建、下载、全曲解码这类 2 秒级操作，如果它是命令主路径的一部分，
就必须改造成「标记 + 后台线程」，命令立即返回：

```rust
// ✅ 照这个模板：锁内只写标志，重建交给后台线程
let rate = { let e = engine().lock()?; e.want_exclusive.store(on, Release); ... };
std::thread::Builder::new().name("mode-switch".into()).spawn(move || {
    if let Ok(mut e) = engine().lock() { let _ = e.start(...); }
})?;
Ok(status_locked(&engine().lock()?))   // 立刻返回"切换中"
```

### 8. 前端 `void promise` 必须 `.catch()` 写日志

```ts
void native.seek(ms);                          // ❌ 失败完全静默
void native.seek(ms).catch(e => log(`seek 失败: ${e}`));  // ✅
```

项目铁律原话：「凡是 void promise → 必须 .catch() 写日志，否则失败完全静默」。

### 9. 整数参数必须显式取整

Tauri 的 `invoke` 参数类型严格：`u64/u32/i32` 收到浮点会**整条命令被拒**。
前端调用前 `Math.round()`。症状是"拖了进度条弹回原位"这类诡异现象。

### 10. 前端持久化的开关，每次 start 都要显式传给后端

后端标志是内存态，重启即丢。只在设置页改一次 → 重启后前端显示"开"、
后端实际"关"。`start(options)` 里每次都带 `exclusive`、`matchSourceRate`。

---

## 二、审查清单（改代码前逐条过）

### A. 命令层

- [ ] 每个 `#[tauri::command]` 是 `fn` 还是 `async fn`？同步的是否纯内存？
- [ ] 同步命令体里 grep：`std::fs`、`lofty`、`symphonia`、`reqwest`、`Command::new`、`sleep`
- [ ] 所有耗时命令是否 `spawn_blocking`？join 失败是否转 `Result`？
- [ ] `lib.rs` 的 `generate_handler!` 是否覆盖全部命令？契约脚本是否通过？
- [ ] 生产代码是否有 `unwrap`/`expect`？（排除 `cfg(test)`）

### B. 锁

- [ ] `Mutex::lock()` 是否用 `unwrap_or_else(|e| e.into_inner())`？
- [ ] 锁内是否有 `sleep` / IO / 网络 / 子进程 / 设备协商？（必须移出）
- [ ] 是否存在"全局主锁"被长操作持有，同时被高频命令争抢？
- [ ] 高频轮询命令（`setInterval` 调用）是否已无锁化 / 读原子快照？

### C. 状态与事件

- [ ] `app.manage` 是否只调一次？命令里是否重复 manage？
- [ ] 状态写盘是否先 clone 再释放锁？
- [ ] `emit` 事件是否有对应 `listen` 且在 `dispose` 里 `unlisten`？
- [ ] 前端所有 `setInterval` 是否都有句柄 + `clearInterval`？
- [ ] 异常路径（panic / early return）是否会把 `AtomicBool` 这类"忙"标志卡死？
  → 用 RAII guard，Drop 里复位。

### D. 高频推送

- [ ] 频谱/进度这类每帧事件，是否在音频回调线程里做了重活？
  （回调里只该 `emit` 轻量数据，或写无锁队列由别的线程消费）
- [ ] 日志是否在高频路径（回调、每帧）里调用？（每次 open 文件 = 磁盘 IO）

### E. 打包与分发（Windows）

🔴 **安装版必须默认带上 WebView2 自动安装。** 用户原话：
「安装版都要带上 webviewInstallMode 让它自动装」。不要每次靠人记得加。

`src-tauri/tauri.conf.json` → `bundle.windows`：

```json
"bundle": {
  "active": true,
  "targets": ["nsis"],
  "icon": ["icons/32x32.png", "icons/128x128.png",
           "icons/128x128@2x.png", "icons/icon.ico"],
  "windows": {
    "webviewInstallMode": {
      "type": "downloadBootstrapper",
      "silent": true
    },
    "nsis": {
      "installMode": "currentUser",
      "languages": ["SimpChinese", "English"]
    }
  }
}
```

**三种模式怎么选**

| type | 安装包增量 | 何时用 |
|---|---|---|
| `skip`（Tauri 默认） | 0 | 只发给确定是 Win10/11 的用户 |
| **`downloadBootstrapper`（默认选这个）** | **0**（运行时才下 ~1.5MB） | **通用场景，需联网** |
| `offlineInstaller` | **+150 MB** | 完全离线 / 内网 / 老系统 |

`silent: true` 很关键 —— 否则会弹出 WebView2 安装向导让用户自己点。

**产物与验收**

- 安装版 `Aurora Music_x.y.z_x64-setup.exe` 通常只有 **2-3 MB**，
  这是**正常**的（Tauri 用系统 WebView2，不打包 Chromium）。
  Electron 同款应用 80-150 MB，别误以为打包失败。
- 免安装版 = `target/release/<name>.exe` 直接拷走即可，**不需要带文件夹**。
- 安装版是**自解压**的：不能只把这一个 exe 拷到别的机器"直接跑"，
  必须双击安装（它会把程序释放到 AppData）。
- 建议同时产出两份：安装版（给普通用户，有开始菜单/卸载入口）+
  免安装单文件（给 U 盘/绿色使用）。

**图标白边（必查）**

🔴 **先说最坑的一条：Tauri 有图标嵌入缓存，改图标文件不重新打包 = 白改。**

2026-12-11 实证踩坑：`icon.ico` 明明已经是 6 层全 PNG，
但 exe 里始终是旧的全 BMP 帧，怎么重打都没用。

**根因**：`tauri-build` 只在 `build.rs` 变更时才重新嵌入图标资源。
单纯替换 `icons/*.ico` 不触发。

**解法（两步缺一不可）**：

```bash
npx tauri icon app-icon.png    # ① 用官方命令生成，省得自己拼 ICO
touch src-tauri/build.rs       # ② 强制触发重新嵌入
npx tauri build --no-bundle
```

**验证图标真的进去了**（不要靠肉眼猜）：

```python
# 保存为 check_icon.py，用法: python check_icon.py <exe路径>
import struct, sys
d = open(sys.argv[1], 'rb').read()
pe = struct.unpack('<I', d[0x3C:0x40])[0]
nsec = struct.unpack('<H', d[pe+6:pe+8])[0]
opt = pe + 24
opt_size = struct.unpack('<H', d[pe+20:pe+22])[0]
rsrc_rva, _ = struct.unpack('<II', d[opt+112+16:opt+112+24])   # PE32+ 数据目录[2]
sec = opt + opt_size
secs = []
for i in range(nsec):
    o = sec + i*40
    vs, va, rs, rp = struct.unpack('<IIII', d[o+8:o+24])
    secs.append((va, vs, rp, rs))
def rva2off(rva):
    for va, vs, rp, rs in secs:
        if va <= rva < va + max(vs, rs): return rp + (rva - va)
rsrc = rva2off(rsrc_rva)
res = []
def walk(off, path):
    _,_,_,_,nn,nid = struct.unpack('<IIHHHH', d[off:off+16])
    for i in range(nn+nid):
        eo = off + 16 + i*8
        nameid, offset = struct.unpack('<II', d[eo:eo+8])
        if offset & 0x80000000:
            walk(rsrc + (offset & 0x7FFFFFFF), path + [nameid & 0x7FFFFFFF])
        else:
            rva, size, _, _ = struct.unpack('<IIII', d[rsrc+offset:rsrc+offset+16])
            res.append((path, rva, size))
walk(rsrc, [])
for p, rva, sz in sorted([x for x in res if x[0] and x[0][0]==3], key=lambda x: x[2]):
    o = rva2off(rva); b = d[o:o+sz]
    if b[:8] == b'\x89PNG\r\n\x1a\n':
        w, h = struct.unpack('>II', b[16:24]); print(f'  {sz:7d}B PNG {w}x{h}')
    else:
        _, bw, bh = struct.unpack('<Iii', b[:12]); print(f'  {sz:7d}B BMP {bw}x{abs(bh)//2}  ← 有问题')
```

正常结果应该是**全 PNG 帧**：
```
 930B PNG 16x16    1788B PNG 24x24    2799B PNG 32x32
5298B PNG 48x48    8516B PNG 64x64   91817B PNG 256x256
```
如果看到 `1144B BMP 16x16` 这类，说明还是旧的 —— 缓存没清掉。

**为什么 BMP 帧会出问题**

BMP 帧没有 alpha 通道，只能靠 **1-bit AND 掩码**表达透明：
- 掩码位 = 1 → 透明
- 掩码位 = 0 → **不透明，直接画它的 RGB**

而且**透明像素的 RGB 通常是 (0,0,0)**。两者一叠加，
圆角四角就被画成黑块 / 深色角。这正是任务栏看到"四个角有问题"的来源。

→ 所以：**ICO 尽量用全 PNG 帧**（Vista+ 全支持），彻底绕开 AND 掩码。

**源图本身的问题（第二层）**

1. 源图（1024×1024）里图形没铺满 —— 比如圆角方块只占 127~895，
   四周 130px 背景在缩到 32px 时就成了白圈
2. ICO 里缺 256 层 → 高 DPI 下 Windows 拿错尺寸再缩放
3. 底部自带投影 → 小尺寸下看着像脏边
4. **棋盘格"假透明"**：很多 AI 出图把棋盘格画进 RGB 像素，
   文件本身是 colortype=2（无 alpha）。这种情况别浪费时间抠图，
   **让用户重新导出带透明通道的 PNG**（colortype=6）。
   判断方法：读 IHDR 第 9 字节，6 = RGBA，2 = RGB。

**处理要点：必须用几何/连通性遮罩抠图，绝不能按亮度/颜色判断。**
设计图常用白色做图案（白色音符、白色圆环），按亮度抠会把图案一起抠掉，
结果整个图标变黑。

推荐做法（一次成功）：
- 紫色主体 → 洪水填充取连通块
- 与图像边缘连通的浅色 → 背景
- 不与边缘连通但在方块内的浅色 → 是图案，保留
这样不需要猜任何圆角半径，圆角/描边/背景全自动。

**验收标准**：把图标分别贴到深色(#2B2B2B)和白色背景上看一遍，
两种背景下边缘都不能发白或发黑。

**验收命令**

```bash
npx tauri build --no-bundle   # 只编译 release，快（~3.5 min）
npx tauri build --bundles nsis  # 出安装包
```

编译后会覆盖 `target/release/<name>.exe`，记得同步复制到分发目录
（否则容易把旧 exe 发给别人）。

---

## 🔴 诊断方法论：怎么证明"主线程被阻塞"（比看后端日志准）

**症状**：界面卡顿/未响应，但后端日志看起来一切正常。

**手法**：在最高频的轮询命令里加一条节流诊断日志（每 N 次打一条）：

```rust
#[tauri::command]
pub fn native_position() -> Option<(u64, u64, bool)> {
    let s = live_state()?;
    let (pos, dur, playing) = (/* 读原子量 */);
    {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let n = LAST.fetch_add(1, Ordering::Relaxed);
        if n % 50 == 0 {   // 100ms × 50 = 每 5 秒一条
            logger::log(&format!("[diag] 前端读到: pos={pos}ms dur={dur} playing={playing}"));
        }
    }
    Some((pos, dur, playing))
}
```

然后用日志时间戳算间隔：

| 观察 | 结论 |
|---|---|
| 稳定 5.0s | 正常（节流设计） |
| 突然 8-10s | **主线程被阻塞** |
| 后端水位日志同期**照常在打** | 后端活着 → 阻塞在前端/主线程，不是后端慢 |

**为什么有效**：后端线程在打日志说明音频引擎活着；前端节流日志断档说明
JS 主线程没法执行 `setInterval`。两者一对照，责任方立刻明确。

**反向教训**：这次前几轮一直盯着后端锁和采样率，因为它们"看起来像原因"；
真正的原因（主线程被 IO 占）只有对照前后端日志时序才浮出来。

## 三、实战案例（Aurora Music 审计，可直接对照症状）

### 症状 → 根因 对照表

| 症状 | 根因 | 修法 |
|---|---|---|
| **新开软件点播放就卡、切歌卡、窗口"未响应"、进度条 00:00、6 秒后弹"听不到声音"** | **切歌路径上一串同步命令在主线程做文件 IO**：`native_probe_rate`(symphonia 解析文件头)、`native_duration_of`、`read_lyrics`、`find_lyric`、`analyze_energy`(整曲解码)、`native_start`(独占协商) | 全部改 `pub async fn` + `spawn_blocking`。**这是最终真凶，`native_start` 只是其中一个** |
| 切歌卡几秒、界面未响应 | `native_play_file` 持引擎锁调 `e.start()`（含 `dec.stop()` 2s ack + `sleep(300ms)` + 独占协商） | 分快慢两路：同率只做两次极短锁投递命令；异率命令立即返回、重建+装载丢后台线程 + 代次（AtomicU64）保护防连切覆盖 |
| 切歌后进度条卡住 / 位置错乱 | `PENDING_SEEK` 是全局静态，跨歌残留 | `playFile` 开头 `take_pending_seek()` 清空；`restore_after_rebuild` 按新文件时长校验位置合法性 |
| 每次切 44.1k 的歌都重建（卡 5-8 秒） | 采样率比较拿"请求值"比"设备实际值"，设备协商不出 44.1k 就永远不等 | 用 `last_source_rate`（上次处理的**源**采样率）比较，不用 `ex.sample_rate` |
| 切歌时"听不到声音"提示误报 | position 轮询拿锁排队 → position 停住 → 6 秒看门狗置位 | 轮询命令无锁快照 |
| watchdog 每 700ms 的 `nativeDiag` 也卡 | 同样拿引擎锁 | 同上，diag 只读原子量 |
| 切歌瞬间歌词面板调用后界面冻结 | `analyze_energy` 同步命令做整曲解码 | async + spawn_blocking |
| 批量导入文件卡住 | `import_files` 同步 → lofty 读时长 | async + spawn_blocking |
| 自动扫描从此失效 | `BUSY_SCAN.swap(true)` 后 panic 未复位 | RAII guard |
| 下载完成入库卡顿 | `download_ingest` 同步 → lofty | async + spawn_blocking |

### 两个容易忽略的细节（本次修复踩到）

1. **锁内做文件 IO 同样违规**：`native_play_file` 原来在持锁时调
   `sample_rate_of(path)`（读文件头）。这既阻塞其他命令，也把 IO 藏在锁里。
   修法：解析移到锁外，锁内只读标志。
2. **命令"后台化"后必须加代次保护**：异率切歌立即返回、重建丢后台，
   若用户快速连点下一首，旧任务完成时会把新歌覆盖。
   用 `AtomicU64` 代次：每次调用自增，后台线程装载前核对，不一致就放弃。
3. **不是所有持锁重建都要后台化**：`native_start` 也持锁重建，但它的语义是
   "必须返回真实 ready 状态"。后台化会破坏 `st.running` 判断 → 前端误判。
   判断标准：**命令若需要返回值反映重建后的真实状态，就别后台化；
   改成"后台化 + 事件通知"才行**。

### P0/P1/P2 分级标准

- **P0**：直接复现"界面未响应 / 卡死"，或数据损坏。必修。
- **P1**：特定操作下卡顿、资源泄漏、状态失步。应修。
- **P2**：设计瑕疵、静默失败、可维护性。择机修。

### 已确认"正确"的参照实现（照抄这些）

| 场景 | 文件（Aurora） | 要点 |
|---|---|---|
| 异步命令 + spawn_blocking | `commands.rs::get_track_meta` | join 失败转 String 错误 |
| 锁内只快照、锁外写盘 | `state.rs::save_library` | clone → drop lock → write |
| 长操作后台化 | `native_playback.rs::native_set_exclusive` | 标记返回 + 后台线程 |
| 无锁状态快照 | `audio/decoder.rs::live_state` | OnceLock + RwLock + Arc |
| 契约守护 | `scripts/check-contract.mjs` | 双向比对命令名 + 参数名 |

---

## 四、执行流程（新建项目 / 审查时）

1. **新建项目**：先按「一、铁律」搭骨架，命令层一开始就分 sync/async，
   一开始就带契约脚本。
2. **审查存量**：按「二、审查清单」A→B→C→D 逐条过，用 grep 定位违规：
   ```bash
   # 同步命令里的耗时操作
   grep -rn "#\[tauri::command\]" -A 10 src-tauri/src | grep -E "fn |fs::|lofty|reqwest"
   # 危险 unwrap
   grep -rn "\.unwrap()\|\.expect(" src-tauri/src | grep -v cfg(test)
   # 高频命令的锁
   grep -rn "lock()" src-tauri/src/native_playback.rs
   ```
3. **出报告**：按 P0/P1/P2 分级，每条给「定位 / 违反哪条铁律 / 导致现象 / 修法」。
4. **改之前**：让用户确认优先级，**不要一次性全改完丢给用户**。
5. **改之后**：`cargo test --lib` + 契约脚本必须通过；能实时验证的跑一次实时冒烟。
6. **要发布时**：先确认「二、审查清单 E. 打包与分发」—— 特别是
   `webviewInstallMode: downloadBootstrapper` 有没有配、ICO 有没有 256 层、
   源图有没有留白。**这三项缺任何一项，用户在别的机器上都会遇到问题**
   （装不上 / 图标白边 / 打不开）。
