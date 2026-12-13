import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

type Tone = "default" | "accent" | "success" | "warn" | "danger" | "muted";

const TONES: Record<Tone, string> = {
  default: "bg-white/70 text-ink-2 border-white/80",
  accent: "bg-[var(--accent-soft)] text-accent-deep border-transparent",
  success: "bg-[rgba(17,166,127,0.14)] text-[#0B7B5C] border-transparent",
  warn: "bg-[rgba(192,138,46,0.16)] text-[#8A6114] border-transparent",
  danger: "bg-[rgba(240,67,92,0.13)] text-[#B71F35] border-transparent",
  muted: "bg-[rgba(120,126,180,0.13)] text-ink-3 border-transparent",
};

/** shadcn/ui 风格 Badge：小号圆角标签，用于音质 / 音源状态 */
export function Badge({
  children,
  tone = "default",
  className,
  title,
}: {
  children: ReactNode;
  tone?: Tone;
  className?: string;
  title?: string;
}) {
  return (
    <span
      title={title}
      className={cn(
        "inline-flex h-[18px] shrink-0 items-center gap-1 rounded-[5px] border px-[6px]",
        "text-[9.5px] font-semibold leading-none tracking-[0.01em]",
        TONES[tone],
        className
      )}
    >
      {children}
    </span>
  );
}
