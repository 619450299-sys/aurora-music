import { FileMusic, Music2, Subtitles, Type, Info } from "lucide-react";
import { useEffect, useRef } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api } from "@/lib/api";
import type { EnergyEnvelope } from "@/lib/types";
import { engine } from "@/lib/audio";
import { useLocalCover } from "@/lib/cover";
import { native } from "@/lib/native";
import { FluidBackdrop } from "./FluidBackdrop";
import { usePlayer } from "@/store/player";
import { useSettings } from "@/store/settings";
import { useApp } from "@/store/app";
import { toast } from "@/store/toast";
import {
  advanceAnchor,
  estimatePosition,
  makeAnchor,
  heldAnimation,
  heldAnimationFromSpans,
  heldLetterTiming,
  spanRatio,
  splitChars,
  allocateCharSpansByEnergy,
  HELD_THRESHOLD_DEFAULT,
  HELD_THRESHOLD_MAX,
  HELD_THRESHOLD_MIN,
  splitCharSpans,
  splitCharSpansFromTimes,
} from "@/lib/karaoke";
import { cn } from "@/lib/utils";

/**
 * 歌词字号三档。
 *
 * 只缩放「字号」，行距用 em 跟着比例走，所以视觉节奏不变。
 * 当前行（正在唱的那句）按同一比例放大，保持和两侧行的对比关系。
 */
const FONT_STEPS = [
  { name: "小", active: 16.5, normal: 12.5 },
  { name: "中", active: 19.5, normal: 14.5 },
  { name: "大", active: 23, normal: 17 },
] as const;

export function LyricsPanel({ className }: { className?: string }) {
  const song = usePlayer((s) => s.current());
  const lyrics = usePlayer((s) => s.lyrics);
  const lyricIndex = usePlayer((s) => s.lyricIndex);
  const lyricPath = usePlayer((s) => s.lyricPath);
  const lyricStatic = usePlayer((s) => s.lyricStatic);
  const seek = usePlayer((s) => s.seek);
  const playing = usePlayer((s) => s.playing);
  const attachLyric = useApp((s) => s.attachLyric);
  const settings = useSettings();
  /**
   * 流体背景的取色源：当前歌曲封面。
   * 取不到时 FluidBackdrop 内部用主题色兜底，不会空白。
   */
  const cover = useLocalCover(song?.filepath);
  const fluidOn = Boolean(settings.get("lyricFluidBackdrop", true));
  const fluidIntensity = Number(settings.get("lyricFluidIntensity", 60)) || 60;
  // 字号档位：0=小 1=中 2=大，默认最小档（和改动前一致）
  const fontStep = Math.min(
    2,
    Math.max(0, Number(settings.get("lyricFontStep", 0)) || 0)
  );
  const fs = FONT_STEPS[fontStep];
  // 长音涟漪阈值：在设置页可调，这里夹紧到安全范围，
  // 防止别人手改配置文件塞进 0 或 99999 导致"每字都抬"或"永不触发"。
  const heldThreshold = Math.min(
    HELD_THRESHOLD_MAX,
    Math.max(
      HELD_THRESHOLD_MIN,
      Number(settings.get("lyricHeldThresholdMs", HELD_THRESHOLD_DEFAULT)) ||
        HELD_THRESHOLD_DEFAULT
    )
  );

  const listRef = useRef<HTMLDivElement>(null);
  const listInnerRef = useRef<HTMLDivElement>(null);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  /** 当前行的逐字元素：键是 `${行索引}:${字索引}` */
  const charRefs = useRef<Record<string, HTMLSpanElement | null>>({});
  /**
   * 当前歌曲的能量包络（用于普通 LRC 的逐字分配）。
   *
   * 用 ref 不用 state：它只被每帧的绘制循环读取，更新它不该触发重渲染。
   * 分析是异步的，晚到不影响 —— 下一帧自然就用上了。
   */
  const envelopeRef = useRef<EnergyEnvelope | null>(null);

  // 换歌 → 后台分析能量包络（离线，和播放状态无关）
  const songPath = song?.filepath ?? "";
  useEffect(() => {
    envelopeRef.current = null;
    if (!songPath) return;
    let cancelled = false;
    // 🔴 用 try/catch 包住同步部分：如果 api 上根本没这个函数
    // （老版本后端、或预览 mock 漏了），调用会**同步抛错**，
    // 而 .catch() 接不住同步异常 —— 整个歌词面板会崩掉。
    // 2026-12-11 预览环境就踩了这一下。
    try {
      void api
        .analyzeEnergy(songPath)
        .then((env) => {
          if (!cancelled) envelopeRef.current = env;
        })
        .catch(() => {
          // 分析失败不致命：逐字分配退回平分估算
        });
    } catch {
      // 没有这个能力就静默跳过
    }
    return () => {
      cancelled = true;
    };
  }, [songPath]);

  // 行切换 → 居中滚动
  useEffect(() => {
    const idx = lyricIndex;
    if (idx < 0) return;
    const el = rowRefs.current[idx];
    if (el) el.scrollIntoView({ block: "center", behavior: "smooth" });
  }, [lyricIndex]);

  // 卡拉 OK 填充：每帧直写 DOM，不触发 React 重渲染
  useEffect(() => {
    let last = -1;
    let anchor = makeAnchor(0, performance.now(), 1, false);
    let lastPos = -1;
    let lastPlaying = false;

    const off = native.onTick((pos, _dur, playing) => {
      const lineList = usePlayer.getState().lyrics;
      if (!lineList.length) return;

      // 位置或播放状态变了 → 更新锚点（只有真的来新位置才重锚）
      if (pos !== lastPos || playing !== lastPlaying) {
        const now = performance.now();
        anchor = advanceAnchor(anchor, pos, now, 1, playing, pos !== lastPos);
        lastPos = pos;
        lastPlaying = playing;
      }

      // 用外推出来的位置找当前行，行内再按字数插值算字级进度
      const estimated = estimatePosition(anchor, performance.now());
      let lo = 0;
      let hi = lineList.length - 1;
      let found = -1;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (lineList[mid].timeMs <= estimated + 30) {
          found = mid;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      if (found !== last) {
        // 行切换：把上一行的扫色和涟漪全部复位。
        // 单层方案下扫色靠 background-position，非活动行根本不拆字，
        // 所以只需清掉字上的 transform / filter / opacity。
        for (const key of Object.keys(charRefs.current)) {
          const el = charRefs.current[key];
          if (el) {
            el.style.transform = "";
            el.style.filter = "";
            el.style.opacity = "";
          }
        }
        last = found;
      }
      if (found >= 0) {
        const lineStart = lineList[found].timeMs;
        const lineEnd = lineList[found + 1]?.timeMs ?? lineStart + 4500;
        const elapsed = estimated - lineStart;
        const chars = splitChars(lineList[found].text || "");
        const lineText = lineList[found].text || "";
        const lineDur = Math.max(0, lineEnd - lineStart);
        // 🔴 优先用增强 LRC 的逐字时间（真实时间），没有才按字数平分估算。
        // wordTimes 是「相对行首」，和 elapsed 同一坐标系，可直接用。
        // 逐字时间的三个来源，按可靠度从高到低：
        //  1. 增强 LRC 的 `<mm:ss.xx>` 标签（真实时间，最准）
        //  2. 能量包络的 onset 检测（普通 LRC 也能用，能识别长音）
        //  3. 按字数平分（最后的兜底）
        const hasWordTimes = (lineList[found].wordTimes?.length ?? 0) > 0;
        const sungCount = splitChars(lineText).length;
        const spans =
          (hasWordTimes
            ? splitCharSpansFromTimes(lineText, lineList[found].wordTimes ?? [], lineDur)
            : null) ??
          allocateCharSpansByEnergy(
            sungCount,
            lineStart,
            lineEnd,
            envelopeRef.current ? { rms: envelopeRef.current.rms, stepMs: envelopeRef.current.stepMs } : null
          ) ??
          splitCharSpans(lineText, lineDur);
        // 长音涟漪：只让**真正拖长的那个字**抬起来。
        //
        // 🔴 用 span 判定而不是 `heldAnimation(text, duration)`：
        // 后者按"整行时长 ÷ 字数"算平均，只要有字拖长音、其余字唱得快，
        // 平均就被拉低，涟漪永远不触发 —— 而这恰恰是长音最常见的形态。
        // 现在逐字时间已知（增强 LRC），直接看每个字自己的长度。
        // 只要有真实 span（逐字时间或能量检测）就用 span 判定；
        // 只有最原始的平分估算才退到旧的整行平均公式。
        const heldList =
          hasWordTimes || envelopeRef.current
            ? heldAnimationFromSpans(lineText, spans, lineDur, heldThreshold)
            : heldAnimation(lineText, lineDur);
        // 建 Map：每帧对每个字做 find 太浪费，字多的时候会卡
        const heldMap = heldList
          ? new Map(heldList.map((a) => [a.charIndex, a]))
          : null;

        // 逐字：每个字一条渐变背景，扫色 = 平移渐变分界点。
        // background-size 是 200%，所以 position 从 100% → 0%
        // 正好让分界点从字的右边走到左边，走完即整字着色。
        for (let ci = 0; ci < chars.length; ci++) {
          const el = charRefs.current[`${found}:${ci}`];
          if (!el) continue;
          const r = spanRatio(spans[ci], elapsed);
          el.style.backgroundPosition = `${((1 - r) * 100).toFixed(1)}% 0`;

          // 涟漪：只对"唱出来的字"生效
          const anim = heldMap?.get(ci);
          if (!anim) {
            if (el.style.transform) {
              el.style.transform = "";
              el.style.opacity = "";
              el.style.filter = "";
            }
            continue;
          }
          const { durationMs, delayMs } = heldLetterTiming(
            anim.index,
            anim.total,
            Math.max(0, lineEnd - lineStart),
            elapsed,
            1
          );
          // 进度 0..1：延迟未到 = 0，走完 = 1
          const t = Math.min(
            1,
            Math.max(0, (elapsed - delayMs) / Math.max(1, durationMs))
          );
          // 抬升曲线：正弦拱形，中段最高
          const lift = Math.sin(Math.PI * t) * anim.strength;
          el.style.transform = `translateY(${(-5 * lift).toFixed(2)}px) scale(${(1 + 0.07 * lift).toFixed(3)})`;
          el.style.opacity = String(1 - 0.18 * lift);
          el.style.filter =
            lift > 0.02 ? `brightness(${(1 + 0.35 * lift).toFixed(2)})` : "";
        }
      }
    });
    return off;
  }, []);

  const pickLyric = async () => {
    if (!song) return;
    const picked = await openDialog({
      multiple: false,
      filters: [{ name: "歌词文件", extensions: ["lrc", "srt", "LRC", "SRT"] }],
    });
    if (typeof picked === "string") {
      await attachLyric(song.id, picked);
    }
  };

  return (
    <section className={cn("relative flex min-h-0 flex-col overflow-hidden rounded-card glass p-4", className)}>
      {/* 流体背景：垫在内容之下，pointer-events:none 不拦点击 */}
      {fluidOn && (
        <FluidBackdrop
          coverUrl={cover.url}
          playing={playing}
          intensity={fluidIntensity}
        />
      )}
      <div className="relative flex items-center justify-between">
        <div className="flex items-center gap-2">
          <span className="flex h-7 w-7 items-center justify-center rounded-full bg-accent-soft text-accent-deep">
            <Subtitles size={13} strokeWidth={2.4} />
          </span>
          <div>
            <p className="text-[12.5px] font-semibold leading-tight text-ink">歌词</p>
            <p className="max-w-[220px] truncate text-[10.5px] font-medium text-ink-3">
              {lyricPath ? lyricPath.split(/[\\/]/).pop() : "未关联歌词文件"}
            </p>
          </div>
        </div>
        <button
          className="pill press h-7"
          onClick={pickLyric}
          disabled={!song}
          title="选择 .lrc / .srt 文件"
        >
          <FileMusic size={12} strokeWidth={2.2} />
          关联歌词
        </button>
      </div>

      <div
        ref={listRef}
        className="scroll-thin relative mt-3 min-h-0 flex-1 overflow-y-auto pr-1"
        style={{ maskImage: "linear-gradient(180deg, transparent 0, #000 26px, #000 calc(100% - 26px), transparent)" }}
      >
        {lyrics.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-center">
            {song ? (
              <>
                <Music2 size={22} className="text-ink-3/60" strokeWidth={1.6} />
                <p className="text-[12.5px] font-medium text-ink-2">这首歌还没有歌词</p>
                <p className="max-w-[260px] text-[11px] leading-relaxed text-ink-3">
                  把同名 .lrc 放在音频旁边会自动匹配，也可以手动选择文件
                </p>
              </>
            ) : (
              <p className="text-[12.5px] font-medium text-ink-3">播放一首歌后这里会显示滚动歌词</p>
            )}
          </div>
        ) : lyricStatic ? (
          /* 纯文本歌词（无时间标签）：静态展示，不逐行高亮/不滚动，不可点击跳转 */
          <div className="flex flex-col gap-1.5 pb-6">
            <div className="mb-1 flex items-start gap-1.5 rounded-[10px] bg-white/35 px-2 py-1.5 text-[10px] leading-relaxed text-ink-3">
              <Info size={11} className="mt-[1px] shrink-0" />
              该歌只提供纯文本歌词（没有时间轴），仅作静态展示，无法逐行高亮
            </div>
            {lyrics.map((line, i) => (
              <p
                key={i}
                className="max-w-full whitespace-pre-wrap rounded-[10px] px-2 py-1 text-ink-2"
                style={{ fontSize: `${fs.normal}px`, lineHeight: 1.7 }}
              >
                {line.text || "♪"}
              </p>
            ))}
          </div>
        ) : (
          <div
            ref={listInnerRef}
            className="flex flex-col gap-1"
            style={{
              paddingTop: lyricIndex >= 0 ? "32%" : undefined,
              paddingBottom: lyricIndex >= 0 ? "32%" : undefined,
            }}
          >
            {lyrics.map((line, i) => {
              const active = i === lyricIndex;
              const passed = i < lyricIndex;
              const text = line.text || "♪";
              const chars = splitChars(text);
              return (
                <div
                  key={`${line.timeMs}-${i}`}
                  ref={(el) => (rowRefs.current[i] = el)}
                  onClick={() => seek(line.timeMs)}
                  className={cn(
                    "relative max-w-full cursor-pointer self-start rounded-[10px] px-2 py-1.5 transition-colors duration-300 ease-soft",
                    active ? "bg-white/45" : "hover:bg-white/25"
                  )}
                >
                  {/* ---------- 单层文字 + 渐变扫色 ----------
                      旧做法是「底色层 + 绝对定位的彩色层」叠两个文字层，
                      靠 clip-path 揭开上层。问题：
                        · 两层各自排版，字号/字距有亚像素差 → 重影
                        · 涟漪要位移，两层必须同步，稍一遗漏就错位
                      现在只用**一层**文字：每个字自带一条渐变背景
                      （高亮色 → 底色），用 background-clip:text 让
                      背景只显现在字形上。扫色 = 移动渐变的分界点，
                      字形本身只画一次，物理上不可能重影。 */}
                  <span
                    className={cn(
                      "block whitespace-nowrap transition-[font-size] duration-300 ease-soft",
                      active
                        ? "font-semibold leading-[1.5] tracking-tight"
                        : passed
                          ? "leading-[1.7] text-ink-3/75"
                          : "leading-[1.7] text-ink-3"
                    )}
                    style={{ fontSize: `${active ? fs.active : fs.normal}px` }}
                  >
                    {active
                      ? chars.map((ch, ci) => (
                          <span
                            key={ci}
                            ref={(el) => {
                              charRefs.current[`${i}:${ci}`] = el;
                            }}
                            className="inline-block whitespace-pre will-change-transform"
                            style={{
                              // 两段渐变：左段高亮色、右段底色。
                              // 用 background-size 拉宽到一个字宽，
                              // 再靠 background-position 平移分界点。
                              backgroundImage:
                                "linear-gradient(90deg, var(--lyric-sung) 50%, var(--lyric-base) 50%)",
                              backgroundSize: "200% 100%",
                              backgroundPosition: "100% 0",
                              WebkitBackgroundClip: "text",
                              backgroundClip: "text",
                              color: "transparent",
                            }}
                          >
                            {ch}
                          </span>
                        ))
                      : text}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 底栏：左边提示，右边字号切换。
          字号按钮用「A 字形大小」表达档位，不用 +/- 号 ——
          点一下就换下一档，不用选。 */}
      <div className="mt-1 flex items-center justify-between gap-2">
        {lyrics.length > 0 ? (
          <div className="flex items-center gap-1.5 text-[10.5px] font-medium text-ink-3">
            <span className="h-1 w-1 rounded-full bg-accent" />
            {lyricStatic ? "纯文本歌词（无时间轴）" : "点击任意一行可跳转到该句"}
          </div>
        ) : (
          <span />
        )}
        <button
          onClick={() => settings.set("lyricFontStep", (fontStep + 1) % 3)}
          title={`歌词字号：${FONT_STEPS[fontStep].name}（点击切换）`}
          className="press flex shrink-0 items-center gap-1 rounded-full bg-white/55 px-2 py-1 text-[10px] font-semibold text-ink-2 ring-1 ring-white/70 transition-colors hover:bg-white/80"
        >
          {/* 三个 A 递增大小 + 档位文字（小/中/大），当前档深色高亮 */}
          <span className="flex items-end gap-[1.5px]">
            {FONT_STEPS.map((st, i) => (
              <Type
                key={st.name}
                size={7 + i * 2.5}
                strokeWidth={2.6}
                className={i === fontStep ? "text-accent-deep" : "text-ink-3/45"}
              />
            ))}
          </span>
          <span className="tabular-nums">{FONT_STEPS[fontStep].name}</span>
        </button>
      </div>
    </section>
  );
}
