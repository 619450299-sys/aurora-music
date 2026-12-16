import { AnimatePresence, motion } from "framer-motion";
import { Check, ChevronDown } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { cn } from "@/lib/utils";

export interface SelectOption<T extends string> {
  value: T;
  label: string;
  hint?: string;
  disabled?: boolean;
}

/**
 * shadcn/ui 风格 Select。
 *
 * 不用原生 `<select>`：原生下拉在 WebView2 里是一块系统白板，
 * 和玻璃面板完全割裂。这里用自绘浮层，行为与 shadcn 一致：
 * 点击外部关闭、Esc 关闭、选中项打勾、支持 disabled。
 */
export function Select<T extends string>({
  value,
  options,
  onChange,
  placeholder = "请选择",
  className,
  disabled,
  width = 168,
}: {
  value: T | null;
  options: SelectOption<T>[];
  onChange(v: T): void;
  placeholder?: string;
  className?: string;
  disabled?: boolean;
  width?: number;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const current = options.find((o) => o.value === value);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <div ref={ref} className={cn("relative", className)} style={{ width }}>
      <button
        type="button"
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "flex h-8 w-full items-center justify-between gap-2 rounded-[10px] px-2.5",
          "bg-white/70 text-[11.5px] font-semibold text-ink ring-1 ring-white/80",
          "transition-colors hover:bg-white/90 outline-none",
          "focus-visible:ring-2 focus-visible:ring-[var(--accent-soft)]",
          "disabled:opacity-45 disabled:pointer-events-none"
        )}
      >
        <span className={cn("truncate", !current && "text-ink-3 font-medium")}>
          {current?.label ?? placeholder}
        </span>
        <ChevronDown
          size={13}
          strokeWidth={2.4}
          className={cn("shrink-0 text-ink-3 transition-transform", open && "rotate-180")}
        />
      </button>

      <AnimatePresence>
        {open && (
          <motion.div
            initial={{ opacity: 0, y: -4, scale: 0.98 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: -4, scale: 0.98 }}
            transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
            className={cn(
              "absolute left-0 right-0 top-[calc(100%+4px)] z-[130] overflow-hidden rounded-[12px]",
              "select-menu border border-white/70 bg-[rgba(255,255,255,0.92)] p-1 backdrop-blur-xl",
              "shadow-[0_24px_48px_-24px_rgba(30,32,80,0.55)]"
            )}
          >
            {options.map((o) => {
              const active = o.value === value;
              return (
                <button
                  key={o.value}
                  type="button"
                  disabled={o.disabled}
                  onClick={() => {
                    onChange(o.value);
                    setOpen(false);
                  }}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-[8px] px-2 py-[7px] text-left",
                    "text-[11.5px] transition-colors",
                    o.disabled
                      ? "cursor-not-allowed text-ink-3/60"
                      : active
                        ? "bg-[var(--accent-soft)] font-semibold text-accent-deep"
                        : "font-medium text-ink-2 hover:bg-white/80 hover:text-ink"
                  )}
                >
                  <span className="flex min-w-0 flex-1 items-baseline truncate">
                    {o.label}
                    {o.hint && (
                      <span className="ml-1 text-[10px] font-normal text-ink-3">{o.hint}</span>
                    )}
                  </span>
                  {active && <Check size={12} strokeWidth={2.8} className="shrink-0" />}
                </button>
              );
            })}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
