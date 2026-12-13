import { useEffect, useRef } from "react";
import { Activity, SlidersHorizontal } from "lucide-react";
import { engine, EFFECT_MAP } from "@/lib/audio";
import { native } from "@/lib/native";
import { bandEdges, bandMagnitudes, followLevel, scaleBands } from "@/lib/spectrum";
import { usePlayer } from "@/store/player";
import { cn } from "@/lib/utils";

const BARS = 48;

/**
 * 实时频谱：数据来自 AnalyserNode（真实 PCM），
 * 用 canvas 手绘 —— 每帧只画一次，不受 React 渲染节奏影响。
 *
 * 卡片底部的「切换」是音效面板的**唯一图形入口**（顶部那颗音效药丸只做展示）。
 */
export function VisualizerCard({
  className,
  onOpenEffects,
}: {
  className?: string;
  /** 把触发按钮自己传出去，音效浮层以它为锚点「长出来」 */
  onOpenEffects(anchor?: HTMLElement): void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const playing = usePlayer((s) => s.playing);
  const effect = usePlayer((s) => s.effect);
  const gains = usePlayer((s) => s.gains);
  const effectName = EFFECT_MAP[effect]?.name ?? "标准";
  const stages = engine.activeStages(effect);
  const playingRef = useRef(playing);
  playingRef.current = playing;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx2d = canvas.getContext("2d");
    if (!ctx2d) return;

    const values = new Float32Array(BARS);

    const scaled = new Float32Array(BARS);
    // 原生引擎每 ~33ms 推一帧，先缓存，绘制帧按 60fps 跑
    let latestBands: Float32Array | null = null;
    const unsubSpectrum = native.onSpectrum((frame) => {
      latestBands = Float32Array.from(frame.bands);
    });
    let raf = 0;
    let width = 0;
    let height = 0;

    const resize = () => {
      const dpr = window.devicePixelRatio || 1;
      const rect = canvas.getBoundingClientRect();
      width = rect.width;
      height = rect.height;
      canvas.width = Math.max(1, Math.floor(width * dpr));
      canvas.height = Math.max(1, Math.floor(height * dpr));
      ctx2d.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(canvas);

    const readColors = () => {
      const style = getComputedStyle(document.documentElement);
      return {
        accent: style.getPropertyValue("--accent").trim() || "#6E5BF0",
        deep: style.getPropertyValue("--accent-deep").trim() || "#4B3BC4",
      };
    };
    let colors = readColors();
    const colorTimer = window.setInterval(() => {
      colors = readColors();
    }, 1500);

    const draw = () => {
      raf = requestAnimationFrame(draw);
      const w = width;
      const h = height;
      if (w <= 0 || h <= 0) return;

      ctx2d.clearRect(0, 0, w, h);

      // 原生引擎推来的已经是 0..1 归一化后的频段（Rust 侧做过
      // 对数取峰值 / 电平跟随 / 软拐点），这里直接拿来用
      if (latestBands) {
        const n = Math.min(BARS, latestBands.length);
        for (let i = 0; i < n; i++) scaled[i] = latestBands[i];
        for (let i = n; i < BARS; i++) scaled[i] = 0;
      } else {
        scaled.fill(0);
      }

      const gap = Math.max(2, w / BARS / 3.2);
      const barW = Math.max(2, (w - gap * (BARS - 1)) / BARS);
      const baseline = h - 6;

      const grad = ctx2d.createLinearGradient(0, baseline, 0, 8);
      grad.addColorStop(0, colors.deep + "88");
      grad.addColorStop(0.55, colors.accent + "dd");
      grad.addColorStop(1, colors.accent + "ff");

      let energy = 0;
      const t = performance.now() / 1000;
      for (let i = 0; i < BARS; i++) {
        // 归一化 + 软拐点已经在小波形里做完，这里只做时间上的衰减
        const target = playingRef.current ? scaled[i] : 0;
        values[i] = target > values[i] ? target : values[i] * 0.86 + target * 0.14;

        energy += values[i];
      }
      const idle = energy < 0.4 && !playingRef.current;

      // 大卡片时适当放大柱高：全景下画布变高，但频谱值仍在 0..1，
      // 不做补偿就会「柱子只占下半截、上半片空白」。
      // 只对高卡片生效（h > 380），窄卡片保持原样以免顶到标题。
      const heightGain = h > 380 ? Math.min(1.28, 1 + (h - 380) / 1400) : 1;

      for (let i = 0; i < BARS; i++) {
        // 空闲态：用低频正弦「呼吸」，既不死板也不喧闹
        const breathe =
          0.3 + 0.14 * Math.sin(t * 1.15 + i * 0.42) * Math.sin(t * 0.6 - i * 0.18) + 0.08 * Math.sin(i * 0.7);
        const v = idle ? Math.max(0.14, breathe) : values[i];
        const barH = Math.min(
          h - 34,
          Math.max(3, Math.pow(v, 0.78) * (h - 34) * heightGain)
        );
        const x = i * (barW + gap);
        const y = baseline - barH;

        // 主体
        ctx2d.fillStyle = grad;
        ctx2d.beginPath();
        const r = Math.min(barW / 2, 4);
        ctx2d.roundRect(x, y, barW, barH, r);
        ctx2d.fill();

      }

      // 底部基线
      ctx2d.fillStyle = "rgba(120,126,180,0.16)";
      ctx2d.beginPath();
      ctx2d.roundRect(0, baseline + 1, w, 1.5, 1);
      ctx2d.fill();
    };
    raf = requestAnimationFrame(draw);

    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      window.clearInterval(colorTimer);
      unsubSpectrum();
    };
  }, []);

  return (
    <section
      className={cn("relative flex flex-col overflow-hidden rounded-card glass p-4", className)}
      style={{
        // 宽度跟随窗口：小窗口 300px（与改动前一致），
        // 大窗口 / 全屏按 26vw 增长，上限 560px 且不超过父容器 46%。
        // 这样频谱始终保持「横向柱状图」的宽高比，不会变成细长一条。
        width: "clamp(300px, 26vw, min(560px, 46%))",
        flexShrink: 0,
      }}
    >
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <span className="flex h-7 w-7 items-center justify-center rounded-full bg-accent-soft text-accent-deep">
            <Activity size={13} strokeWidth={2.4} />
          </span>
          <div>
            <p className="text-[12.5px] font-semibold leading-tight text-ink">实时频谱</p>
            <p className="text-[10.5px] font-medium text-ink-3">48 段 · 真实 PCM</p>
          </div>
        </div>
        <span className="pill h-6 px-2 text-[10.5px]">{playing ? "LIVE" : "IDLE"}</span>
      </div>

      <div className="relative mt-2 min-h-0 flex-1">
        <canvas ref={canvasRef} className="h-full w-full" />
      </div>

      <div className="mt-2 flex items-center justify-between gap-2 border-t border-[var(--line)] pt-2">
        <div className="min-w-0">
          <p className="truncate text-[10.5px] font-semibold text-ink-2">
            音效 · {effectName}
          </p>
          <p className="truncate text-[9.5px] font-medium text-ink-3">
            {stages.length ? stages.slice(0, 2).join(" · ") : "直通，无额外处理"}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <div className="flex items-end gap-[2px]" aria-hidden>
            {gains.map((g, i) => (
              <span
                key={i}
                className="w-[3px] rounded-full bg-accent/45"
                style={{ height: Math.max(3, 3 + Math.abs(g) * 1.5) }}
              />
            ))}
          </div>
          <button
            className="pill press"
            data-effects-anchor
            data-popover-anchor=""
            onClick={(e) => onOpenEffects(e.currentTarget)}
            title="打开音效面板：切换音效、调节均衡器和动态处理链"
          >
            <SlidersHorizontal size={12} strokeWidth={2.2} />
            切换
          </button>
        </div>
      </div>
    </section>
  );
}
