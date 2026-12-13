import { motion } from "framer-motion";
import { cn } from "@/lib/utils";

/**
 * shadcn/ui 风格 Progress —— 纯展示，不带业务。
 * `indeterminate` 用于总量未知（服务端没给 Content-Length）时来回滑动。
 */
export function Progress({
  value,
  className,
  indeterminate = false,
  tone = "accent",
}: {
  /** 0..100 */
  value: number;
  className?: string;
  indeterminate?: boolean;
  tone?: "accent" | "danger" | "muted";
}) {
  const pct = Math.max(0, Math.min(100, value));
  const fill =
    tone === "danger"
      ? "linear-gradient(90deg,#F0435C,#B71F35)"
      : tone === "muted"
        ? "rgba(120,126,180,0.55)"
        : "linear-gradient(90deg,var(--accent),var(--accent-deep))";

  return (
    <div
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(pct)}
      className={cn(
        "relative h-[6px] w-full overflow-hidden rounded-full bg-[rgba(120,126,180,0.18)]",
        className
      )}
    >
      {indeterminate ? (
        <motion.div
          className="absolute inset-y-0 w-1/3 rounded-full"
          style={{ background: fill }}
          animate={{ left: ["-33%", "100%"] }}
          transition={{ repeat: Infinity, duration: 1.2, ease: "easeInOut" }}
        />
      ) : (
        <motion.div
          className="h-full rounded-full"
          style={{ background: fill }}
          animate={{ width: `${pct}%` }}
          transition={{ type: "spring", stiffness: 160, damping: 26 }}
        />
      )}
    </div>
  );
}
