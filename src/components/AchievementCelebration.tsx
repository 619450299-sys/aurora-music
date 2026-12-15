/**
 * 成就达成动画（全局单例，挂在 App 里）：
 * - 自绘奖杯 SVG（银/金/铂金三档材质）从下方弹入（弹性入场）
 * - 底部星标逐个进场（1~5 颗，按等级）
 * - 撒花：按星标数分档（粒子数 / 扩散半径 / 持续时长），越难面积越大
 * - 动画结束后自动出队；setTimeout 兜底确保一定出队（framer-motion 死循环也没事）
 */
import { useEffect, useMemo, useRef } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence, motion } from "framer-motion";
import { useCelebration, type CelebrationItem, type TrophyTierKey } from "@/store/achievementCelebration";
import { TrophyArt } from "./TrophyArt";

const TIER_META: Record<TrophyTierKey, { label: string; tint: string; glow: string; star: string }> = {
  silver: { label: "银 · 成就达成", tint: "#C9D3E3", glow: "rgba(176,190,214,0.55)", star: "#E8ECF4" },
  gold: { label: "金 · 成就晋升", tint: "#F2C64B", glow: "rgba(242,198,75,0.6)", star: "#F7D872" },
  platinum: { label: "铂金 · 稀有成就", tint: "#8FE3FF", glow: "rgba(120,200,255,0.72)", star: "#EAF6FF" },
};

/** 撒花粒子：数量 / 半径 / 时长按星标数递增（"越难面积越大"） */
function confettiSpec(stars: number) {
  if (stars >= 5) return { count: 150, radius: 520, dur: 2.9, size: 10 };
  if (stars === 4) return { count: 110, radius: 420, dur: 2.6, size: 9 };
  if (stars === 3) return { count: 76, radius: 330, dur: 2.2, size: 8 };
  if (stars === 2) return { count: 50, radius: 260, dur: 1.9, size: 7 };
  return { count: 32, radius: 200, dur: 1.6, size: 7 };
}

const CONFETTI_COLORS = [
  "#E8B84B",
  "#F2D27A",
  "#6E5BF0",
  "#9B8CFF",
  "#F0435C",
  "#2EA05C",
  "#3FA9F5",
  "#F0A81E",
  "#8FE3FF",
];

function Confetti({ stars, seed }: { stars: number; seed: number }) {
  const spec = confettiSpec(stars);
  const pieces = useMemo(() => {
    let s = seed * 9301 + 49297;
    const rnd = () => {
      s = (s * 9301 + 49297) % 233280;
      return s / 233280;
    };
    return Array.from({ length: spec.count }, (_, i) => {
      const angle = rnd() * Math.PI * 2;
      const dist = spec.radius * (0.35 + rnd() * 0.65);
      return {
        i,
        x: Math.cos(angle) * dist,
        y: Math.sin(angle) * dist - 60,
        rot: (rnd() * 720 - 360) | 0,
        delay: rnd() * 0.28,
        dur: spec.dur * (0.75 + rnd() * 0.45),
        size: spec.size * (0.6 + rnd() * 0.8),
        color: CONFETTI_COLORS[(i + seed) % CONFETTI_COLORS.length],
        round: rnd() > 0.55,
      };
    });
  }, [stars, seed, spec.count, spec.radius, spec.size, spec.dur]);

  return (
    <div
      className="pointer-events-none absolute inset-0 flex items-center justify-center overflow-visible"
      aria-hidden
    >
      {pieces.map((p) => (
        <motion.span
          key={p.i}
          initial={{ x: 0, y: 0, opacity: 0, rotate: 0, scale: 0.6 }}
          animate={{ x: p.x, y: p.y, opacity: [0, 1, 0.9, 0], rotate: p.rot, scale: 1 }}
          transition={{
            duration: p.dur,
            delay: p.delay,
            ease: [0.16, 0.84, 0.44, 1],
            times: [0, 0.12, 0.75, 1],
          }}
          style={{
            position: "absolute",
            width: p.size,
            height: p.round ? p.size : p.size * 0.55,
            borderRadius: p.round ? "999px" : "2px",
            background: p.color,
            boxShadow: `0 0 8px ${p.color}66`,
          }}
        />
      ))}
    </div>
  );
}

function TrophyScene({ item, onDone }: { item: CelebrationItem; onDone(): void }) {
  const meta = TIER_META[item.tier];
  const stars = item.stars;
  const duration = stars >= 5 ? 3200 : stars === 4 ? 2900 : stars === 3 ? 2600 : stars === 2 ? 2400 : 2200;
  const timerRef = useRef<number>(0);
  const onDoneRef = useRef(onDone);
  onDoneRef.current = onDone;

  // 兜底：无论动画是否卡住，到时间必出队（绝不卡死队列）
  useEffect(() => {
    timerRef.current = window.setTimeout(() => onDoneRef.current(), duration);
    return () => window.clearTimeout(timerRef.current);
  }, [duration]);

  return (
    <motion.div
      className="pointer-events-none fixed inset-0 z-[300] flex items-center justify-center"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      transition={{ duration: 0.25 }}
    >
      <motion.div
        className="absolute inset-0"
        style={{ background: "rgba(20,22,40,0.42)", backdropFilter: "blur(3px)" }}
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        exit={{ opacity: 0 }}
      />
      <div
        className="absolute rounded-full"
        style={{
          width: stars >= 4 ? 520 : 420,
          height: stars >= 4 ? 520 : 420,
          background: `radial-gradient(circle, ${meta.glow} 0%, transparent 70%)`,
        }}
      />

      <div className="relative flex flex-col items-center">
        <Confetti stars={stars} seed={(item.token ?? 1) * 13 + stars * 7} />

        {/* 奖杯：自绘 SVG，弹性入场 */}
        <motion.div
          initial={{ y: 90, scale: 0.3, rotate: -16, opacity: 0 }}
          animate={{ y: 0, scale: 1, rotate: 0, opacity: 1 }}
          transition={{ type: "spring", stiffness: 320, damping: 18, mass: 0.9 }}
        >
          <TrophyArt tier={item.tier} size={stars >= 4 ? 132 : 112} ribbons />
        </motion.div>

        {/* 星标：一个个进场 */}
        <div className="mt-1 flex items-center gap-1.5">
          {Array.from({ length: stars }, (_, i) => (
            <motion.span
              key={i}
              initial={{ scale: 0, y: 10, opacity: 0, rotate: -30 }}
              animate={{ scale: 1, y: 0, opacity: 1, rotate: 0 }}
              transition={{
                type: "spring",
                stiffness: 480,
                damping: 14,
                delay: 0.35 + i * 0.2,
              }}
              className="text-[22px] leading-none drop-shadow-[0_2px_6px_rgba(0,0,0,0.35)]"
              style={{ color: meta.star }}
            >
              ★
            </motion.span>
          ))}
        </div>

        {/* 文案 */}
        <motion.div
          initial={{ y: 14, opacity: 0 }}
          animate={{ y: 0, opacity: 1 }}
          transition={{ delay: 0.5, duration: 0.3 }}
          className="mt-3 flex flex-col items-center"
        >
          <span
            className="rounded-full px-2.5 py-[3px] text-[10px] font-bold tracking-wide"
            style={{ background: `${meta.tint}26`, color: meta.tint }}
          >
            {meta.label}
            {item.replay ? " · 回放" : ""}
          </span>
          <span className="mt-2 text-[22px] font-bold tracking-tight text-white drop-shadow-[0_4px_14px_rgba(0,0,0,0.45)]">
            {item.name}
          </span>
        </motion.div>
      </div>
    </motion.div>
  );
}

/** 挂在 App 顶层的全局庆祝动画：监听队列，播完一个换下一个 */
export function AchievementCelebration() {
  const queue = useCelebration((s) => s.queue);
  const dequeue = useCelebration((s) => s.dequeue);
  const current = queue[0] ?? null;

  return createPortal(
    <AnimatePresence>
      {current && (
        <TrophyScene
          key={`${current.id}-${current.token ?? 0}`}
          item={current}
          onDone={dequeue}
        />
      )}
    </AnimatePresence>,
    document.body
  );
}
