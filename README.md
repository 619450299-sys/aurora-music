# Aurora Music 2.0

本地音乐播放器。**Tauri 2 + React/TS + Rust 后端**，替代原 PySide6 版本。

- 壳：Tauri 2（Rust 内核 + 系统 WebView2，非 Electron）
- 前端：React 18 + TypeScript + Vite + Tailwind + 自建 shadcn 风格组件 + Framer Motion
- 后端：Rust `#[tauri::command]`，负责文件读写、音频头解析、歌词解析、目录扫描、设置持久化、网络导入、系统调用
- 播放：**Web Audio** 信号链（10 段参数 EQ → 压缩 → 立体声加宽 → 混响 → 软限幅），`AnalyserNode` 拿真实 PCM 做 48 段频谱
- 视觉：浅紫玻璃拟态（冷白画布 + 淡紫渐变 + 白色毛玻璃卡片 + 单一紫罗兰强调色）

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
src/                  前端
  lib/audio.ts        Web Audio 播放引擎（EQ / 效果链 / 频谱 / 位置时钟）
  lib/api.ts          Rust 命令的类型化封装
  store/              zustand：库、播放器、设置、提示
  components/         界面（NowPlaying / Lyrics / Queue / Visualizer / 对话框…）
  LyricsWindow.tsx    桌面歌词（独立窗口，透明置顶）
src-tauri/src/
  state.rs            Song/Playlist 模型 + 原子落盘 + 旧版数据迁移
  audio_meta.rs       MP3/FLAC/WAV/OGG/MP4 时长解析（读文件头，零依赖）
  lrc.rs              LRC / SRT 解析（UTF-8 / GBK 自动识别，支持 offset）
  media.rs            media:// 协议：Range 分段 + CORS，供 <audio> 与 Web Audio 使用
  download.rs         网易云 / 酷狗 / QQ 链接解析与下载（进度事件回推）
  commands.rs         全部命令 + 后台线程调度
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
