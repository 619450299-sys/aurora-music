import { RotateCcw, SlidersHorizontal, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { BAND_COUNT, BAND_LABELS, EFFECTS, STAGE_STATUS, type EffectKey } from "@/lib/audio";
import { native } from "@/lib/native";
import { preampForGains } from "@/lib/eq";
import { usePlayer } from "@/store/player";
import { AnchorPopover } from "./ui/AnchorPopover";
import { ScrollBody } from "./ui/ScrollBody";
import { Button } from "./ui/Button";
import { cn } from "@/lib/utils";

interface Props {
  open: boolean;
  onClose(): void;
  /** 触发按钮；面板从这里「长出来」 */
  anchor: HTMLElement | null;
}

/**
 * 音效与均衡器 —— 锚点浮层形态（从触发按钮「长出来」）。
 * 尺寸与排版沿用原来的模态面板（宽 660、原字号与间距），
 * 只把外壳换成了 AnchorPopover；放不下时由 AnchorPopover 限高 + 正文滚动兜底。
 */
export function EffectsPanel({ open, onClose, anchor }: Props) {
  /** 动态参数下发的 rAF 句柄：拖动滑块时一帧只发一次 IPC */
  const dynRaf = useRef<number>(0);
  const effect = usePlayer((s) => s.effect);
  const gains = usePlayer((s) => s.gains);
  const preamp = preampForGains(gains, 48000);
  const preampDb = 20 * Math.log10(preamp);
  const setEffect = usePlayer((s) => s.setEffect);
  const setGains = usePlayer((s) => s.setGains);

  // 动态链的本地强度（0..1）。切换预设时从预设的 stages 重置。
  const effectStages = useMemo(() => {
    const spec = EFFECTS.find((e) => e.key === effect);
    const raw = (spec?.stages ?? {}) as Record<string, unknown>;
    return {
      subsonic: Boolean(raw.subsonic),
      dynamic_bass: Number(raw.dynamic_bass ?? 0),
      exciter: Number(raw.exciter ?? 0),
      compress: Number(raw.compress ?? 0),
      width: Number(raw.width ?? 1),
      reverb: Number(raw.reverb ?? 0),
    };
  }, [effect]);

  const [localStages, setLocalStages] = useState(effectStages);
  useEffect(() => {
    setLocalStages(effectStages);
  }, [effectStages]);

  const stageLabels = useMemo(() => {
    return Object.entries(effectStages)
      .filter(([, v]) => (typeof v === "boolean" ? v : Number(v) > 0 && Number(v) !== 1))
      .map(([k]) => STAGE_STATUS[k]?.label ?? k);
  }, [effectStages]);

  const curve = useMemo(() => {
    const pts: string[] = [];
    const w = 100;
    const h = 34;
    const n = gains.length;
    for (let i = 0; i < n; i++) {
      const x = (i / (n - 1)) * w;
      const y = h / 2 - (gains[i] / 12) * (h / 2);
      pts.push(`${x.toFixed(2)},${y.toFixed(2)}`);
    }
    return pts.join(" ");
  }, [gains]);

  return (
    <AnchorPopover open={open} onClose={onClose} anchor={anchor} width={660} label="音效与均衡器">
      <div className="flex shrink-0 items-start justify-between gap-6 px-6 pt-5">
        <div className="min-w-0">
          <h2 className="flex items-center gap-2 text-[17px] font-semibold tracking-tight text-ink">
            <SlidersHorizontal size={16} strokeWidth={2.2} className="text-accent-deep" />
            音效与均衡器
          </h2>
          <p className="mt-1 text-[12.5px] leading-relaxed text-ink-2">
            6 段参数均衡（60/150/400/1k/2.4k/15k）+ 级联峰值预衰减，全部在 Rust 侧实时生效。
          </p>
        </div>
        <button onClick={onClose} className="icon-btn h-8 w-8 shrink-0" aria-label="关闭">
          <X size={15} strokeWidth={2.2} />
        </button>
      </div>

      <ScrollBody className="px-6 pb-5 pt-4">
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
          {EFFECTS.map((p) => (
            <button
              key={p.key}
              onClick={() => setEffect(p.key)}
              className={cn(
                "rounded-inner border px-3 py-2.5 text-left transition-all duration-200 ease-soft",
                effect === p.key
                  ? "border-transparent bg-[linear-gradient(180deg,#2b2d3a,#191a22)] text-white shadow-[0_14px_26px_-16px_rgba(20,21,28,0.8)]"
                  : "border-white/60 bg-white/45 text-ink hover:bg-white/70"
              )}
            >
              <p className="text-[12.5px] font-semibold">{p.name}</p>
              <p
                className={cn(
                  "mt-0.5 line-clamp-2 text-[10.5px] leading-snug",
                  effect === p.key ? "text-white/60" : "text-ink-3"
                )}
              >
                {p.desc}
              </p>
            </button>
          ))}
        </div>

        <div className="mt-3 rounded-inner border border-white/60 bg-white/45 px-4 py-3">
          <div className="flex items-center justify-between gap-2">
            <p className="shrink-0 text-[11.5px] font-semibold text-ink-2">频响曲线</p>
            <span className="truncate text-[10.5px] font-medium text-ink-3">
              {stageLabels.length ? stageLabels.join(" · ") : "直通，无额外处理"}
            </span>
            {preamp < 0.999 && (
              <span
                className="shrink-0 rounded-[6px] bg-white/60 px-1.5 py-0.5 text-[9.5px] font-semibold tabular-nums text-ink-2"
                title="为防止提升后削波，整条链前自动衰减这么多"
              >
                预衰减 {preampDb.toFixed(1)} dB
              </span>
            )}
          </div>
          <svg
            viewBox="0 0 100 34"
            preserveAspectRatio="none"
            className="mt-1 h-[46px] w-full overflow-visible"
          >
            <line x1="0" y1="17" x2="100" y2="17" stroke="rgba(120,126,180,0.22)" strokeWidth="0.4" />
            {gains.some((g) => g !== 0) ? (
              <polyline
                points={curve}
                fill="none"
                stroke="var(--accent)"
                strokeWidth="0.9"
                strokeLinejoin="round"
                strokeLinecap="round"
              />
            ) : (
              <line x1="0" y1="17" x2="100" y2="17" stroke="var(--accent)" strokeWidth="0.9" />
            )}
          </svg>
        </div>

        <div className="mt-3 flex items-end justify-between gap-1 rounded-inner border border-white/60 bg-white/45 px-4 pb-2 pt-3">
          {gains.map((g, i) => (
            <div key={BAND_LABELS[i]} className="flex flex-1 flex-col items-center gap-1">
              <span className="text-[9.5px] font-semibold tabular-nums text-ink-3">
                {g > 0 ? `+${g.toFixed(0)}` : g.toFixed(0)}
              </span>
              <div className="flex h-[108px] w-[34px] items-center justify-center">
                <input
                  type="range"
                  min={-12}
                  max={12}
                  step={1}
                  value={g}
                  onChange={(e) => {
                    const next = gains.slice();
                    next[i] = Number(e.target.value);
                    setGains(next);
                  }}
                  className="slider"
                  style={{ width: 108, transform: "rotate(-90deg)" }}
                  aria-label={`${BAND_LABELS[i]} Hz 增益`}
                />
              </div>
              <span className="text-[9.5px] font-medium text-ink-3">{BAND_LABELS[i]}</span>
            </div>
          ))}
        </div>

        <div className="mt-3 rounded-inner border border-white/60 bg-white/45 px-4 py-3">
          <p className="text-[11.5px] font-semibold text-ink-2">动态处理链</p>
          <p className="mt-0.5 text-[10px] leading-snug text-ink-3">
            顺序：次声 → 动态低频 → 谐波激励 → 压缩 → 加宽 → 混响。滑块改变强度，0 = 关闭。
          </p>
          <div className="mt-2.5 space-y-2">
            {(
              [
                ["dynamic_bass", "动态低频", "只在底鼓/贝斯出现时提升低频"],
                ["exciter", "谐波激励", "3kHz 以上软饱和，细节更亮"],
                ["compress", "动态压缩", "软拐点，响的地方收一点"],
                ["reverb", "混响", "Schroeder 四梳状 + 两全通"],
              ] as [keyof typeof localStages, string, string][]
            ).map(([key, label, hint]) => {
              const v = Number((localStages as unknown as Record<string, number>)[key]) || 0;
              return (
                <div key={key} className="flex items-center gap-2.5">
                  <div className="w-[68px] shrink-0">
                    <p className="text-[10.5px] font-semibold text-ink-2">{label}</p>
                  </div>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    value={Math.round(v * 100)}
                    onChange={(e) => {
                      const next = Number(e.target.value) / 100;
                      const cur = { ...(localStages as unknown as Record<string, unknown>) };
                      cur[key] = next;
                      // 拖动时每秒几十个事件，用 rAF 合并：一帧只发一次 IPC
                      setLocalStages({ ...localStages, [key]: next });
                      if (dynRaf.current) cancelAnimationFrame(dynRaf.current);
                      dynRaf.current = requestAnimationFrame(() => {
                        dynRaf.current = 0;
                        void native.setDynamics(cur).catch((err) =>
                          console.error("[dynamics] 下发失败", err)
                        );
                      });
                    }}
                    className="h-[3px] flex-1 cursor-pointer appearance-none rounded-full bg-[rgba(120,126,180,0.25)] accent-[var(--accent)]"
                    aria-label={label}
                    title={hint}
                  />
                  <span className="w-[30px] shrink-0 text-right text-[9.5px] tabular-nums text-ink-3">
                    {Math.round(v * 100)}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      </ScrollBody>

      <div className="flex shrink-0 items-center justify-between gap-3 border-t border-[var(--line)] px-6 py-4">
        <p className="text-[10.5px] leading-relaxed text-ink-3">
          拖动频段只改 EQ；动态链强度可以单独调，切换预设会重置。
        </p>
        <Button variant="glass" size="sm" onClick={() => setGains(new Array(BAND_COUNT).fill(0))}>
          <RotateCcw size={12} strokeWidth={2.2} /> 归零
        </Button>
      </div>
    </AnchorPopover>
  );
}
