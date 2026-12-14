import appIcon from "@/assets/app-icon.png";
import { Cloud, Code2, ExternalLink, FolderOpen, Info, Keyboard, Palette, RefreshCw, ShieldAlert, Speaker, Subtitles, Type, Volume2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { api } from "@/lib/api";
import {
  HELD_THRESHOLD_DEFAULT,
  HELD_THRESHOLD_MAX,
  HELD_THRESHOLD_MIN,
} from "@/lib/karaoke";
import { ACCENTS, applyAccent } from "@/lib/theme";
import { useApp } from "@/store/app";
import { usePlayer } from "@/store/player";
import { useSettings } from "@/store/settings";
import { toast } from "@/store/toast";
import { AccountPanel } from "./AccountPanel";
import { AudioOutputCard } from "./AudioOutputCard";
import { BootSoundImport } from "./BootSoundImport";
import { SnifferRulesPanel } from "./SnifferRulesPanel";
import { Button } from "./ui/Button";
import { Dialog } from "./ui/Dialog";
import { Switch } from "./ui/Switch";
import { cn } from "@/lib/utils";

interface Props {
  open: boolean;
  onClose(): void;
  /** 打开时默认停留的标签页。默认「外观」。 */
  initialTab?: Tab;
  /** 触发按钮，弹窗以它为锚点「长出来 / 缩回去」 */
  anchor?: HTMLElement | null;
}

type Tab = "appearance" | "audio" | "account" | "rules" | "lyrics" | "about";

/** 配色方案。色值在 LyricsWindow 的 lyricPalette() 里统一定义，这里只放文案。 */
const SCHEMES: { key: string; name: string; desc: string; swatch: string }[] = [
  // 烟玫（2026-12-15 替换「极光白」）：莫兰迪双色 —— 未唱藕灰紫 / 扫色干玫瑰
  { key: "rose", name: "烟玫", desc: "莫兰迪双色 · 藕紫→干玫瑰", swatch: "linear-gradient(140deg,#2b2433 0%,#433a4a 32%,#beb2c9 62%,#dda8a5 100%)" },
  { key: "mist", name: "雾霭", desc: "冷灰蓝玻璃，字色偏冷，安静", swatch: "linear-gradient(150deg,#7d90b3,#2c385c)" },
  // 雾陶（2026-12-15 替换原「可可」）：莫兰迪双色 —— 未唱雾蓝灰 / 扫色陶杏
  { key: "clay", name: "雾陶", desc: "莫兰迪双色 · 灰蓝→陶杏", swatch: "linear-gradient(140deg,#3a4652 0%,#687683 40%,#9db0bc 62%,#e4b998 100%)" },
  // 苔沙（2026-12-15 替换「香槟金」）：莫兰迪双色 —— 未唱灰豆绿 / 扫色麦沙
  { key: "moss", name: "苔沙", desc: "莫兰迪双色 · 豆绿→麦沙", swatch: "linear-gradient(140deg,#1e2a24 0%,#37463d 32%,#afc3b2 62%,#e3cea0 100%)" },
  { key: "ocean", name: "深海", desc: "深靛蓝玻璃 + 冰蓝字，低饱和", swatch: "linear-gradient(150deg,#2a4462,#081428)" },
  { key: "lime", name: "青柠黄", desc: "深炭绿玻璃 + 青柠黄字，醒目", swatch: "linear-gradient(150deg,#3a4a2c,#0e140c)" },
];

/** 已下线的旧配色 key → 替代方案（旧存档迁移用）。
 *  2026-12-15：「可可」移除，由「雾陶」双色方案接替 ——
 *  存着 cocoa 的用户直接高亮/显示雾陶，不必手动重选。 */
const SCHEME_LEGACY: Record<string, string> = {
  cocoa: "clay",
  aurora: "rose",
  gold: "moss",
};

/**
 * 三项歌词外观设置的**出厂默认值**。
 *
 * 界面上会给默认位置画一个红点标记：用户调乱之后能一眼看到
 * "原本在哪"，也方便对比自己现在的设置偏了多少。
 * 改这里的值必须和 `settings.get(...)` 里的 fallback 同步，
 * 否则红点会标在一个错误的位置上。
 */
const LYRIC_DEFAULTS = {
  fontSize: 50,
  scheme: "lime",
  opacity: 70,
} as const;

const SHORTCUTS = [
  ["空格", "播放 / 暂停"],
  ["Ctrl + →", "下一首"],
  ["Ctrl + ←", "上一首"],
  ["Ctrl + ↑ / ↓", "音量增减"],
  ["Ctrl + O", "导入音频文件"],
  ["Ctrl + Shift + O", "导入文件夹"],
  ["Ctrl + L", "开关桌面歌词"],
  ["Ctrl + K", "聚焦搜索"],
];

export function SettingsDialog({ open, onClose, initialTab, anchor }: Props) {
  const [tab, setTab] = useState<Tab>(initialTab ?? "appearance");
  // 每次「打开」都回到调用方指定的标签（如"听不到声音"→关于页）。
  // 只依赖 open：用户自己切标签时不该被拽回来。
  useEffect(() => {
    if (open && initialTab) setTab(initialTab);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);
  const settings = useSettings();
  const dataDir = useApp((s) => s.dataDir);
  const songs = useApp((s) => s.songs.length);
  const setLyricsWindowOpen = usePlayer((s) => s.setLyricsWindowOpen);

  // 关于页：真实版本号（唯一来源 = Cargo.toml）+ 手动检查更新
  const [aboutVersion, setAboutVersion] = useState("");
  const [checkState, setCheckState] = useState<
    { kind: "idle" } | { kind: "busy" } | { kind: "text"; msg: string; url?: string }
  >({ kind: "idle" });

  useEffect(() => {
    void api
      .appVersion()
      .then(setAboutVersion)
      .catch(() => {});
  }, []);

  /** 手动检查更新。只查不装 —— 有新版就开浏览器，由用户决定。 */
  const runUpdateCheck = useCallback(async () => {
    setCheckState({ kind: "busy" });
    try {
      const r = await api.updateCheck();
      if (r.check === "update") {
        setCheckState({
          kind: "text",
          msg: `发现新版本 ${r.latest}（当前 ${r.current}）`,
          url: r.url,
        });
      } else if (r.check === "up-to-date") {
        setCheckState({ kind: "text", msg: "已是最新版本" });
      } else {
        setCheckState({ kind: "text", msg: `检查失败：${r.message}` });
      }
    } catch (e) {
      setCheckState({ kind: "text", msg: `检查失败：${e}` });
    }
  }, []);

  const accent = settings.get<string>("accent", "aurora");
  // 关闭窗口时的行为：tray（默认，最小化到托盘）/ exit（退出）。
  // 后端 CloseRequested 与标题栏 X 都读这个键，fallback 必须一致。
  const closeAction = settings.get<string>("closeAction", "tray");
  // 开场动画播完第一轮后是否自动进入主界面。
  // 默认 false（关闭）= 必须点「推门而入」，保持"用户主动进入"的仪式感。
  const bootAutoEnter = settings.get<boolean>("bootAutoEnter", false);
  /** 开场音效默认开 —— 它是品牌动画的一部分，默认静音的动画等于白做 */
  const bootSound = settings.get<boolean>("bootSound", true);
  const fontSize = settings.get<number>("lyricFontSize", LYRIC_DEFAULTS.fontSize);
  // 已下线的方案在旧存档里可能还留着：先把旧 key 别名映射到替代方案，
  // 再校验是否在现行清单里，否则归到默认
  const rawScheme = settings.get<string>("lyricScheme", LYRIC_DEFAULTS.scheme);
  const saved = SCHEME_LEGACY[rawScheme] ?? rawScheme;
  const scheme = SCHEMES.some((s) => s.key === saved) ? saved : LYRIC_DEFAULTS.scheme;
  /** 流体背景（T1 试验版）。默认开，强度 100 */
  const fluidOn = settings.get<boolean>("lyricFluidBackdrop", true);
  // 默认 60：从首屏取色铺出的色团在 100 时边缘偏硬、会压住字，
  // 60 是「能看出氛围感又不抢歌词」的档位（用户实测反馈）。
  const fluidIntensity = Number(settings.get("lyricFluidIntensity", 60)) || 60;
  const opacity = settings.get<number>("lyricOpacity", LYRIC_DEFAULTS.opacity);
  // 长音涟漪阈值（毫秒）。夹紧到安全范围 —— 配置文件被手改成 0 或极大值时
  // 也不能让动效变成"每字都跳"或"永不触发"。
  const heldMs = Math.min(
    HELD_THRESHOLD_MAX,
    Math.max(
      HELD_THRESHOLD_MIN,
      settings.get<number>("lyricHeldThresholdMs", HELD_THRESHOLD_DEFAULT)
    )
  );

  const pickAccent = (key: string) => {
    applyAccent(key);
    settings.set("accent", key);
  };

  return (
    <Dialog
      open={open}
      onClose={onClose}
      anchor={anchor}
      width={620}
      // 固定高度：五个标签的内容长短差别很大（关于很短、外观很长），
      // 不锁高度会在切标签时整窗跳高跳低，很突兀。
      // 与「网络导入」窗口同一套做法：外框锁死，正文区自己滚。
      // 620px：实测各标签 560px 就够，留 60px 余量给「音源账号」
      // 展开登录表单后的增长，同时避免空页面留白过多。
      // 620px 时「嗅探规则」的编辑器 + 按钮 + 测试区放不下，
      // 底部被挤出可视区。提到 700px 并给内容区加滚动兜底。
      height="min(700px, calc(100dvh - 3rem))"
      bodyClassName="flex flex-col"
      title="设置"
      description="外观、桌面歌词与本地数据。所有偏好都会自动保存。"
    >
      <div className="mb-4 flex shrink-0 gap-1 rounded-ctl bg-white/45 p-1">
        {(
          [
            ["appearance", "外观", <Palette size={13} key="p" />],
            ["audio", "音频输出", <Speaker size={13} key="a" />],
            ["lyrics", "桌面歌词", <Subtitles size={13} key="s" />],
            ["account", "音源账号", <Cloud size={13} key="c" />],
            ["rules", "嗅探检测", <Code2 size={13} key="r" />],
            ["about", "关于", <Info size={13} key="i" />],
          ] as [Tab, string, JSX.Element][]
        ).map(([key, label, icon]) => (
          <button
            key={key}
            onClick={() => setTab(key)}
            className={cn(
              "flex flex-1 items-center justify-center gap-1.5 rounded-[11px] py-2 text-[12px] font-semibold transition-all duration-200",
              tab === key ? "bg-white text-ink shadow-[0_6px_16px_-10px_rgba(30,32,80,0.6)]" : "text-ink-3 hover:text-ink-2"
            )}
          >
            {icon}
            {label}
          </button>
        ))}
      </div>

      {/* 内容容器：标签栏固定不动，内容从顶部开始排。
          弹窗高度锁死 → 切标签时窗口不跳；
          内容短的标签多出来的空间留在底部（不与顶部空白对半分，
          那会让每个标签都像「悬浮在半空」）。
          overflow-y-auto：内容超长（如「嗅探检测」的编辑器 + 测试区）
          时在本区域内滚动，而不是把弹窗底部的按钮挤出可视区。

          🔴 内层必须 `h-full`（不是 `min-h-full`）：
          子面板用 `mt-auto` 把某项推到最底部时，需要父级有**确定的
          height** 才能解析百分比。`min-height:100%` 只让父级「至少」这么高，
          height 仍是 auto —— 于是孙级的 `min-height:100%` 解析成 auto，
          `mt-auto` 失效（实测：面板只有 215px，容器 506px，差 291px）。

          用 `h-full` 后父级 height = 506px 有确定值，孙级百分比才成立。
          内容超长时由外层 `overflow-y-auto` 滚动，不会压扁。 */}
      <div className="min-h-0 flex-1 overflow-y-auto pr-1">
        <div className="flex h-full flex-col">
      {tab === "audio" && <AudioOutputCard />}

      {tab === "account" && <AccountPanel />}

      {tab === "rules" && <SnifferRulesPanel />}

      {tab === "appearance" && (
        /*
          排列顺序（用户 2026-12-12 指定）：
            ① 主题色  ② 开场动画自动跳转  ③ 开场主题音  ④ 界面说明
          顺序逻辑：先外观（选色）→ 再启动体验（动画/音）→ 最后说明文档。

          🔴 「听不到声音？按顺序排查」已从本页移除 —— 关于页有同一份更完整的
             排查指引（含设备合成器、直出回退），两处重复维护必然走偏。
             播放页的「听不到声音？点这里」跳转的目标就是关于页，不受影响。
        */
        <div className="space-y-4">
          {/* ① 主题色 */}
          <div>
            <p className="mb-2 text-[11.5px] font-semibold text-ink-2">主题色</p>
            {/* 8 个主题用 4 列排（2 行 × 4，顺序 2026-12-15 用户指定）：
                梦幻紫 雾蓝 翡翠绿 黑白灰 / 烈焰红 暖纸 深海蓝 尊贵金 */}
            <div className="grid grid-cols-4 gap-2">
              {ACCENTS.map((a) => (
                <button
                  key={a.key}
                  onClick={() => pickAccent(a.key)}
                  className={cn(
                    "group flex flex-col items-center gap-1.5 rounded-inner border py-2.5 transition-all duration-200",
                    accent === a.key
                      ? "border-transparent bg-white shadow-[0_10px_22px_-14px_rgba(30,32,80,0.55)]"
                      : "border-white/50 bg-white/35 hover:bg-white/60"
                  )}
                >
                  <span
                    className="h-7 w-7 rounded-full ring-2 ring-white/80"
                    style={{
                      background: `linear-gradient(150deg, ${a.art[0]}, ${a.art[1]} 55%, ${a.art[2]})`,
                      boxShadow: `0 8px 18px -8px ${a.glow}`,
                    }}
                  />
                  <span className="text-[10.5px] font-semibold text-ink-2">{a.name}</span>
                </button>
              ))}
            </div>
          </div>

          {/* ② 关闭窗口时（2026-12-15 新增；关窗行为，紧跟在主题色后） */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="min-w-0">
              <p className="text-[11.5px] font-semibold text-ink-2">关闭窗口时</p>
              <p className="mt-1 text-[10.5px] leading-relaxed text-ink-3">
                最小化到托盘（默认）：点 X / Alt+F4 只隐藏主窗口，音乐继续播放，可在托盘图标恢复或退出。
                <br />
                关窗退出：直接退出软件并停止播放（等价于原来的行为）。
              </p>
            </div>
            <div className="mt-2 grid grid-cols-2 gap-2">
              {(
                [
                  { key: "tray", name: "最小化到托盘", desc: "推荐 · 后台继续播放" },
                  { key: "exit", name: "关窗退出", desc: "直接关闭软件" },
                ] as const
              ).map((opt) => {
                const active = closeAction === opt.key;
                return (
                  <button
                    key={opt.key}
                    onClick={() => settings.set("closeAction", opt.key)}
                    className={cn(
                      "rounded-inner border px-3 py-2 text-left transition-all duration-200",
                      active
                        ? "border-transparent bg-white shadow-[0_10px_22px_-14px_rgba(30,32,80,0.55)]"
                        : "border-white/50 bg-white/35 hover:bg-white/60"
                    )}
                  >
                    <span className="block text-[11.5px] font-semibold text-ink">{opt.name}</span>
                    <span className="mt-0.5 block text-[10px] text-ink-3">{opt.desc}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* ③ 开场动画自动跳转 */}
          <div className="flex items-start gap-3 rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="min-w-0 flex-1">
              <p className="text-[11.5px] font-semibold text-ink-2">开场动画自动跳转</p>
              <p className="mt-1 text-[10.5px] leading-relaxed text-ink-3">
                关闭时（默认）：动画第一轮播完后停在启动页，需点击「推门而入」进入。
                <br />
                开启时：第一轮动画播完自动进入主界面，不用手动点击。
              </p>
            </div>
            <Switch
              checked={bootAutoEnter}
              onCheckedChange={(v) => settings.set("bootAutoEnter", v)}
              label="开场动画自动跳转"
            />
          </div>

          {/* ③ 开场主题音 */}
          <div className="flex items-start gap-3 rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="min-w-0 flex-1">
              <p className="text-[11.5px] font-semibold text-ink-2">开场主题音</p>
              <p className="mt-1 text-[10.5px] leading-relaxed text-ink-3">
                启动页播放一段品牌主题音乐，与动画同步起播。
                <br />
                不循环：播完即止。开启「开场动画自动跳转」时，切进主界面的那一刻淡出。
                <br />
                音量独立于主音量，只受本开关控制。
              </p>
              {/*
                🔴 已知限制（用户 2026-12-12 要求写在界面上）。
                原因：独占会话抢占整块声卡，WebView2 的 <audio> 随之被静音；
                而独占引擎在启动阶段还没装载曲目，渲染端只能送静音。
                这条只说明现象，不改代码 —— 避免用户当 bug 反复反馈。
              */}
              <p className="mt-1.5 text-[10px] leading-relaxed text-ink-3/85">
                ⚠ 开启「独占输出」时，在软件内刷新（Ctrl+R）重新加载开场动画，
                这段音乐会出现断续或中断 —— 独占会话会接管声卡，属已知限制，非故障。
              </p>
              {/* 自定义音频导入：选文件 / 试听 / 恢复内置 */}
              <BootSoundImport />
            </div>
            <Switch
              checked={bootSound}
              onCheckedChange={(v) => settings.set("bootSound", v)}
              label="开场主题音"
            />
          </div>

          {/* ④ 界面说明 */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <p className="text-[11.5px] font-semibold text-ink-2">界面说明</p>
            <ul className="mt-1.5 space-y-1 text-[11px] leading-relaxed text-ink-3">
              <li>· 无边框自绘顶栏，拖拽顶栏可移动窗口，双击可最大化。</li>
              <li>· 窗口尺寸会自动记忆，下次启动按上次大小居中打开。</li>
              <li>· 暂停/切歌/拖动进度条均有平滑过渡，未做任何「动画轰炸」。</li>
            </ul>
          </div>
        </div>
      )}

      {tab === "lyrics" && (
        <div className="space-y-4">
          <div className="flex items-center justify-between">
            <p className="text-[11.5px] font-semibold text-ink-2">
              字号
              <span className="ml-1 font-medium text-ink-3">（默认 50px）</span>
            </p>
            <span className="text-[11px] font-semibold tabular-nums text-accent-deep">{fontSize}px</span>
          </div>
          <input
            type="range"
            min={16}
            max={56}
            value={fontSize}
            onChange={(e) => settings.set("lyricFontSize", Number(e.target.value))}
            className="slider"
          />

          <div>
            <p className="mb-2 text-[11.5px] font-semibold text-ink-2">配色方案</p>
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
              {SCHEMES.map((s) => (
                <button
                  key={s.key}
                  onClick={() => settings.set("lyricScheme", s.key)}
                  className={cn(
                    "relative flex items-center gap-2 rounded-inner border px-2 py-2 text-left transition-all duration-200 ease-soft",
                    scheme === s.key
                      ? "border-transparent bg-[linear-gradient(180deg,#2b2d3a,#191a22)] text-white shadow-[0_12px_22px_-14px_rgba(20,21,28,0.8)]"
                      : "border-white/55 bg-white/40 text-ink hover:bg-white/65"
                  )}
                >
                  {/* 色板：直接给眼睛看这套配色长什么样，比纯文字描述有用 */}
                  <span
                    className="h-7 w-7 shrink-0 rounded-[9px] ring-1 ring-black/10"
                    style={{ background: s.swatch }}
                  />
                  <span className="min-w-0">
                    <span className="block truncate whitespace-nowrap text-[11.5px] font-semibold">
                      {s.name}
                      {/* 默认配色在名字后面标注。写在名字行内而不是另起一行，
                          省掉一格高度，六个卡片仍能排成 3×2 的整齐网格。 */}
                      {s.key === LYRIC_DEFAULTS.scheme && (
                        <span
                          className={cn(
                            "ml-0.5 text-[9px] font-medium",
                            scheme === s.key ? "text-white/60" : "text-ink-3"
                          )}
                        >
                          （默认）
                        </span>
                      )}
                    </span>
                    <span
                      className={cn(
                        "mt-0.5 block truncate text-[9.5px] leading-snug",
                        scheme === s.key ? "text-white/55" : "text-ink-3"
                      )}
                    >
                      {s.desc}
                    </span>
                  </span>
                </button>
              ))}
            </div>
          </div>

          <div>
            <div className="mb-1 flex items-center justify-between">
              <p className="text-[11.5px] font-semibold text-ink-2">
                背景透明度
                <span className="ml-1 font-medium text-ink-3">（默认 70%）</span>
              </p>
              <span className="text-[11px] font-semibold tabular-nums text-accent-deep">{opacity}%</span>
            </div>
            <input
              type="range"
              min={0}
              max={100}
              value={opacity}
              onChange={(e) => settings.set("lyricOpacity", Number(e.target.value))}
              className="slider"
            />
          </div>

          {/*
            流体背景。
            🔴 这是 T1 试验版：去掉了 `lighter` 加法混合，改普通 alpha 叠加。
               2026-12-11 完整版曾因「切独占后界面点不动」被永久移除，
               现在按影响因素逐项验证，这一项是最可疑的。
               如果这版仍然卡死，说明不是混合模式的问题，需要继续 T2/T3。
          */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="flex items-start gap-3">
              <div className="min-w-0 flex-1">
                <p className="text-[11.5px] font-semibold text-ink-2">歌词区流体背景</p>
                <p className="mt-1 text-[10.5px] leading-relaxed text-ink-3">
                  从封面取色，几个色团缓慢游动，随低频轻轻胀缩。
                  <br />
                  暂停时自动停画，不费电。
                </p>
              </div>
              <Switch
                checked={fluidOn}
                onCheckedChange={(v) => settings.set("lyricFluidBackdrop", v)}
                label="歌词区流体背景"
              />
            </div>

            {fluidOn && (
              <>
                <div className="mt-2.5 flex items-center justify-between">
                  <p className="text-[11px] font-semibold text-ink-2">强度</p>
                  <span className="text-[11px] font-semibold tabular-nums text-accent-deep">
                    {fluidIntensity}%
                  </span>
                </div>
                <input
                  type="range"
                  min={20}
                  max={100}
                  step={5}
                  value={fluidIntensity}
                  onChange={(e) =>
                    settings.set("lyricFluidIntensity", Number(e.target.value))
                  }
                  className="slider mt-1"
                />
                <p className="mt-1 text-[10px] leading-relaxed text-ink-3/85">
                  数值越高色团越明显；嫌抢字就把这里调低。
                </p>
              </>
            )}
          </div>

          {/* 主要操作放在最上面：进来先看到"打开歌词窗口"，
              调参和说明都排在它后面（用户反馈原来压在底部要滚才看得到）。 */}
          <Button
            variant="accent"
            size="sm"
            className="w-full"
            onClick={async () => {
              try {
                await api.openLyricsWindow();
                // 用**真实可见性**回填，而不是想当然写 true
                const visible = await api.lyricsWindowVisible().catch(() => true);
                setLyricsWindowOpen(visible);
                if (visible) toast.info("桌面歌词已开启，可拖拽到任意位置");
              } catch (e) {
                toast.error(`打开失败：${e}`);
              }
            }}
          >
            <Type size={13} /> 打开桌面歌词窗口
          </Button>

          {/* 长音涟漪：拖长音的那一个字会抬起来再落下。
              判定依据是「这个字持续了多久」，阈值越高越不容易触发。 */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="flex items-center justify-between">
              <p className="text-[11.5px] font-semibold text-ink-2">长音涟漪灵敏度</p>
              <span className="text-[11px] font-semibold tabular-nums text-accent-deep">
                {heldMs} ms
                {heldMs === HELD_THRESHOLD_DEFAULT && (
                  <span className="ml-1 rounded-[4px] bg-[rgba(46,160,92,0.14)] px-1 py-0.5 text-[9px] font-bold text-[#0A6E55]">
                    默认最优
                  </span>
                )}
              </span>
            </div>

            {/* 先讲清楚"这是什么"，再讲怎么调 —— 很多人第一次看到这一项
                不知道涟漪指什么，也不知道为什么自己那儿没效果。 */}
            <p className="mt-1.5 text-[10.5px] leading-relaxed text-ink-3">
              唱到某个字时，如果这个字被<b className="text-ink-2">明显拖长</b>
              （比如「啊——」），歌词里的这个字会轻轻抬起来再落下，像水面涟漪。
              这是纯视觉点缀，不影响播放。
            </p>

            <input
              type="range"
              min={HELD_THRESHOLD_MIN}
              max={HELD_THRESHOLD_MAX}
              step={50}
              value={heldMs}
              onChange={(e) =>
                settings.set("lyricHeldThresholdMs", Number(e.target.value))
              }
              className="slider mt-2"
            />
            {/* 刻度：左右标出极端值的效果，让人知道自己在往哪调 */}
            <div className="mt-1 flex justify-between text-[9.5px] text-ink-3">
              <span>{HELD_THRESHOLD_MIN}ms · 很容易触发</span>
              <span>{HELD_THRESHOLD_MAX}ms · 几乎不触发</span>
            </div>
            <p className="mt-2 text-[10.5px] leading-relaxed text-ink-3">
              {heldMs <= 450
                ? "偏灵敏：普通唱词也可能抬起，视觉上会比较乱。"
                : heldMs >= 1200
                  ? "偏保守：只有极慢的长音才触发，多数歌看不到效果。"
                  : "只有明显拖长的字会抬起来。数值越大越不容易触发。"}
            </p>

            {/* 没效果的最常见原因不是参数，而是歌词文件本身 */}
            <div className="mt-2 rounded-[8px] bg-white/50 p-2">
              <p className="flex items-start gap-1.5 text-[10px] leading-relaxed text-ink-3">
                <Info size={11} className="mt-0.5 shrink-0 text-ink-2/70" />
                <span>
                  <b className="text-ink-2">看不到效果？</b>多半是歌词文件的问题：
                  必须是<b className="text-ink-2">逐字（增强型）LRC</b>，
                  每行要带 <code className="rounded bg-white/80 px-1">&lt;00:12.34&gt;</code>
                  这种逐字时间戳。普通 LRC 只有整行时间、没有逐字信息，
                  程序无从判断每个字唱了多久，涟漪就不会出现。
                  另外只有当<b className="text-ink-2">歌词面板可见</b>时才看得到
                  —— 桌面歌词窗口里不显示这个效果。
                </span>
              </p>
              <p className="mt-1.5 flex items-start gap-1.5 text-[10px] leading-relaxed text-ink-3">
                <Info size={11} className="mt-0.5 shrink-0 text-ink-2/70" />
                <span>
                  想看到效果，可以拿一份逐字歌词对比：右键歌曲 →
                  <b className="text-ink-2">「关联歌词文件…」</b>
                  选中带逐字时间戳的 .lrc 即可。
                </span>
              </p>
            </div>

            <button
              className="mt-2 text-[10.5px] font-semibold text-accent-deep hover:underline"
              onClick={() =>
                settings.set("lyricHeldThresholdMs", HELD_THRESHOLD_DEFAULT)
              }
            >
              恢复默认（{HELD_THRESHOLD_DEFAULT}ms）
            </button>
          </div>

        </div>
      )}

      {tab === "about" && (
        <div className="space-y-3">
          <div className="flex items-center gap-3 rounded-inner border border-white/60 bg-white/45 p-3">
            {/* 真实图标，和桌面/任务栏一致 */}
            <img
              src={appIcon}
              alt=""
              draggable={false}
              className="h-11 w-11 shrink-0 rounded-[12px] object-contain"
            />
            <div>
              <p className="text-[13px] font-semibold text-ink">
                Aurora Music{aboutVersion ? ` ${aboutVersion}` : ""}
              </p>
              <p className="mt-0.5 text-[10.5px] text-ink-2">
                制作者：<b className="font-semibold">五年hhqwx001</b>
              </p>
              <p className="mt-0.5 text-[10.5px] text-ink-3">
                Tauri 2 · Rust 后端 · React + Tailwind 前端 · Web Audio 播放链
              </p>
            </div>
          </div>

          {/* 检查更新：只查不装，有新版开浏览器。启动时后端也会自动查一次，
              查到会在标题栏显示一个小圆点（不打扰）。 */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <p className="text-[11.5px] font-semibold text-ink-2">版本更新</p>
                <p className="mt-0.5 text-[10px] leading-relaxed text-ink-3">
                  {checkState.kind === "busy"
                    ? "正在检查…"
                    : checkState.kind === "text"
                      ? checkState.msg
                      : "从 GitHub 检查是否有新版本，不会自动安装。"}
                </p>
              </div>
              <div className="flex shrink-0 gap-1.5">
                {checkState.kind === "text" && checkState.url && (
                  <Button
                    size="sm"
                    onClick={() => {
                      void api.openExternal(checkState.url!).catch(() => {});
                    }}
                  >
                    <ExternalLink size={12} /> 打开下载页
                  </Button>
                )}
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={checkState.kind === "busy"}
                  onClick={runUpdateCheck}
                >
                  <RefreshCw size={12} /> 检查更新
                </Button>
              </div>
            </div>
          </div>

          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <div className="flex items-center justify-between">
              <p className="text-[11.5px] font-semibold text-ink-2">本地数据</p>
              <Button variant="glass" size="xs" onClick={() => void api.openDataDir()}>
                <FolderOpen size={12} /> 打开目录
              </Button>
            </div>
            <p className="mt-1 break-all text-[10.5px] leading-relaxed text-ink-3">{dataDir}</p>
            <p className="mt-1 text-[10.5px] text-ink-3">
              音乐库 {songs} 首 · 数据以 JSON 原子写入，歌单与设置分开存储
            </p>
          </div>

          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <p className="mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold text-ink-2">
              <Keyboard size={13} /> 快捷键
            </p>
            <div className="grid grid-cols-2 gap-x-4 gap-y-1">
              {SHORTCUTS.map(([key, label]) => (
                <div key={key} className="flex items-center justify-between gap-2">
                  <span className="text-[10.5px] text-ink-3">{label}</span>
                  <span className="rounded-[6px] bg-white/70 px-1.5 py-0.5 text-[9.5px] font-semibold text-ink-2">
                    {key}
                  </span>
                </div>
              ))}
            </div>
          </div>

          {/* 无声排查指引：播放页的"听不到声音？点这里"会直接跳到本页 */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <p className="mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold text-ink-2">
              <Volume2 size={13} /> 听不到声音？按顺序排查
            </p>
            <ol className="space-y-1.5 text-[10.5px] leading-relaxed text-ink-3">
              <li className="flex gap-1.5">
                <span className="shrink-0 font-semibold text-ink-2">1.</span>
                <span>
                  确认左上角是<b className="text-ink-2">「正在播放」</b>且进度条在走。
                  若进度不动，说明音频没起来 —— 双击歌曲重新播放一次。
                </span>
              </li>
              <li className="flex gap-1.5">
                <span className="shrink-0 font-semibold text-ink-2">2.</span>
                <span>
                  点<b className="text-ink-2">「音频输出」</b>标签，确认输出设备不是
                  「系统默认」而是<b className="text-ink-2">你正在用的音箱/耳机</b>。
                  USB DAC、显示器音箱常见问题是选错了设备。
                </span>
              </li>
              <li className="flex gap-1.5">
                <span className="shrink-0 font-semibold text-ink-2">3.</span>
                <span>
                  若开了<b className="text-ink-2">独占模式</b>，先关掉试一次。
                  某些声卡（尤其是 HDMI、USB 音频）独占协商成功但不出声，
                  关掉会回退到共享模式，通常立刻有声。
                </span>
              </li>
              <li className="flex gap-1.5">
                <span className="shrink-0 font-semibold text-ink-2">4.</span>
                <span>
                  检查<b className="text-ink-2">音量</b>（播放栏右下角）和系统音量，
                  以及是否误触了静音。
                </span>
              </li>
              <li className="flex gap-1.5">
                <span className="shrink-0 font-semibold text-ink-2">5.</span>
                <span>
                  仍无声：点上方<b className="text-ink-2">「打开目录」</b>，进入
                  <code className="mx-0.5 rounded bg-white/70 px-1 text-[10px]">logs</code>
                  文件夹，把 <code className="rounded bg-white/70 px-1 text-[10px]">aurora.log</code>
                  发给开发者 —— 里面记录了设备协商、解码和输出回调的完整过程。
                </span>
              </li>
            </ol>
            <p className="mt-2 border-t border-white/60 pt-1.5 text-[10px] leading-relaxed text-ink-3">
              提示：日志里搜 <code className="rounded bg-white/70 px-1">独占引擎启动</code>
              、<code className="mx-0.5 rounded bg-white/70 px-1">输出回调</code>
              、<code className="rounded bg-white/70 px-1">解码装载</code>
              三行，通常能直接定位问题在哪一环。
            </p>
          </div>

          {/* 免责声明 + 落款：软件性质说明，放在页面最末尾 */}
          <div className="rounded-inner border border-white/60 bg-white/40 p-3">
            <p className="mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold text-ink-2">
              <ShieldAlert size={13} /> 使用声明
            </p>
            <div className="space-y-1 text-[10.5px] leading-relaxed text-ink-3">
              <p>本软件为个人制作，仅供学习交流使用。</p>
              <p>请勿传播或用于商业用途。</p>
              <p>使用所产生的一切后果由使用者自行承担。</p>
            </div>
            <p className="mt-2 border-t border-white/60 pt-1.5 text-right text-[10.5px] font-semibold text-ink-2">
              —— 五年hhqwx001
            </p>
          </div>
        </div>
      )}
        </div>
      </div>
    </Dialog>
  );
}
