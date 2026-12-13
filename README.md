# Aurora Music 2.0

[![Release](https://img.shields.io/github/v/release/619450299-sys/aurora-music?style=flat-square&color=7c6bd9)](https://github.com/619450299-sys/aurora-music/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/619450299-sys/aurora-music/total?style=flat-square&color=7c6bd9)](https://github.com/619450299-sys/aurora-music/releases)
[![License](https://img.shields.io/github/license/619450299-sys/aurora-music?style=flat-square&color=7c6bd9)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-7c6bd9?style=flat-square)](#下载)

本地音乐播放器。**Tauri 2 + React/TS + Rust 后端**，替代原 PySide6 版本。

- 壳：Tauri 2（Rust 内核 + 系统 WebView2，非 Electron）
- 前端：React 18 + TypeScript + Vite + Tailwind + 自建 shadcn 风格组件 + Framer Motion
- 后端：Rust `#[tauri::command]`，负责文件读写、音频头解析、歌词解析、目录扫描、设置持久化、网络导入、系统调用
- 播放：**Rust 端 PCM 解码 → ring buffer → WASAPI 输出**（共享 / 独占两种），EQ、动态链、FFT 全在 Rust 里跑，前端只负责把频谱画出来
- 视觉：浅紫玻璃拟态（冷白画布 + 淡紫渐变 + 白色毛玻璃卡片 + 单一紫罗兰强调色）

## 技术特性

### 输出：能真的做到比特完美

- **WASAPI 独占**——绕开 Windows 系统混音器，样本直送设备。共享模式必然过一
  次重采样与混音，独占是唯一能听到原始位的路径。
- **格式回退链** `F32 → S24_3LE → S24_4LE → S16`。大量消费级声卡（Realtek ALC、
  多数 USB 小尾巴）在独占模式下直接拒绝 `IEEE_FLOAT`，只收 PCM；没有这条链，
  用户打开独占也永远到不了比特完美。
- **采样率策略**——默认恒定 48 kHz，切歌零重建、不断音；需要逐轨精确时打开
  「跟随歌曲采样率」，44.1 kHz 的曲子以 44.1 kHz 直出（代价是每首重开设备，
  静音 0.3–0.5 秒）。
- **位深转换抖动**——降到 16 位时用 TPDF 抖动，不是直接截断；
  `to_i16 / to_i24 / to_i32` 全部按 2ⁿ 位级精确缩放。

![音频输出设置](docs/screenshots/output.jpg)

> 设置 → 音频输出。独占生效时卡片直接标出「比特完美 · 独占 · 无重采样 · S24_4LE」
> 与当前采样率；下面四项条件逐条打勾，不满足就明说哪一条没满足。

### 处理：六段动态链，顺序不可调

次声滤除 → 动态低频 → 谐波激励 → 压缩 → 立体声加宽 → 混响。

这个顺序是设计约束，不是随手排的：次声必须最先（否则低频提升会把 20 Hz 以下
放大到过载），压缩与加宽必须在混响之前（否则混响尾会被压出呼吸感）。

另有 **6 段参数 EQ**（60 / 150 / 400 / 1k / 2.4k / 15k Hz，Q = 0.707），带
**级联峰值预衰减**——算的是六段叠加后的真实峰值，而不是简单给每条减 3 dB。

### 界面

- **48 段实时频谱**：真实 PCM 做 FFT，峰值保持 + 电平跟随 + 软拐点
- **逐字歌词扫色**：按字定时推进，长音有单独的字形隆起动画（阈值可调）
- **桌面歌词**：独立透明置顶窗口，不占主窗口版面
- **契约机器守护**：`scripts/check-contract.mjs` 在每次 build 前比对 Rust 命令
  签名与前端 `invoke` 参数，对不上直接中止打包

### 数据安全

音乐库与设置用「临时文件 + 原子 rename」落盘，写一半断电也不会留下半个 JSON；
首次启动自动接管旧版 `%APPDATA%\PersonalMusicPlayer` 的歌单。

## 界面

| 主界面 | 桌面歌词 |
|---|---|
| ![主界面](docs/screenshots/main.jpg) | ![桌面歌词](docs/screenshots/lyrics.jpg) |

| 音效链与 EQ | 启动页 |
|---|---|
| ![音效](docs/screenshots/eq.jpg) | ![启动页](docs/screenshots/welcome.jpg) |

## 下载

不想装 Rust / Node 环境的话，直接取现成安装包：

| 版本 | 大小 | 下载 |
|---|---|---|
| **安装版** | 3.3 MB | [Aurora-Music-2.0.0-Setup.exe](https://github.com/619450299-sys/aurora-music/releases/latest/download/Aurora-Music-2.0.0-Setup.exe) |
| **便携版** | 8.9 MB | [Aurora-Music-2.0.0-Portable.exe](https://github.com/619450299-sys/aurora-music/releases/latest/download/Aurora-Music-2.0.0-Portable.exe) |

- 安装版：装进系统，带开始菜单与卸载项
- 便携版：免安装，解压即用，不写注册表

全部版本见 [Releases](https://github.com/619450299-sys/aurora-music/releases)。

## 目录

```
src/                    前端
  lib/native.ts         Rust 引擎封装：位置 / 频谱 / 独占状态事件、抖动熔断
  lib/api.ts            Rust 命令的类型化封装
  lib/karaoke.ts        逐字扫色与长音判定
  lib/audio.ts          Web Audio 引擎（浏览器预览模式用，桌面版走 Rust 引擎）
  store/                zustand：库、播放器、设置、提示
  components/           界面（NowPlaying / Lyrics / Queue / Visualizer / 对话框…）
  LyricsWindow.tsx      桌面歌词（独立窗口，透明置顶）
src-tauri/src/
  audio/                解码 → ring → 输出；EQ / 动态链 / 频谱 / WASAPI 独占
  native_playback.rs    Rust 播放引擎：装载、起播、seek、排空、位置现算
  state.rs              Song/Playlist 模型 + 原子落盘 + 旧版数据迁移
  audio_meta.rs         MP3/FLAC/WAV/OGG/MP4 时长解析（读文件头，零依赖）
  lrc.rs                LRC / SRT 解析（UTF-8 / GBK 自动识别，支持 offset）
  media.rs              media:// 协议：Range 分段 + CORS
  download/             网络导入：平台 adapter + 任务队列 + 标签回写
  commands.rs           全部命令 + 后台线程调度
  shutdown.rs           退出流程（门闩 + 有界清理）
```

## 开发

双击根目录的批处理（推荐，会自动补齐 Cargo 路径）：

- `启动开发版.bat` —— 开发模式，前端热更新、Rust 改动自动重编译
- `一键打包发布版.bat` —— 出 `release\Aurora Music.exe`

命令行等价：

```bash
npm install
npm run tauri:dev        # 开发（热更新）
npm run tauri:build      # 产出安装包 target/release/bundle/nsis/
```

浏览器里看界面（无需 Tauri 运行时，数据为内存替身）：

```bash
npm run preview:build && npm run preview:serve   # http://localhost:4180/preview.html
```

## 快捷键

| 键 | 作用 |
|---|---|
| 空格 | 播放 / 暂停 |
| Ctrl + ←/→ | 上一首 / 下一首 |
| Ctrl + ↑/↓ | 音量 ±5 |
| Ctrl + O | 导入音频文件 |
| Ctrl + Shift + O | 导入文件夹 |
| Ctrl + L | 开关桌面歌词 |
| Ctrl + K | 聚焦搜索 |

## 数据位置

`%APPDATA%\com.fiveyears.auroramusic\`

- `library.json` 音乐库与歌单（临时文件 + 原子 rename 写入）
- `settings.json` 音量 / 播放模式 / 音效 / 主题 / 歌词样式
- `cache/songs`、`cache/lyrics` 网络导入缓存

首次启动会自动接管旧版 `%APPDATA%\PersonalMusicPlayer\music_data.json` 的歌单。

## 许可证

[GPL-3.0](LICENSE)。可自由使用、修改、分发；基于本项目的衍生作品必须以同样的
GPL-3.0 协议开源。
