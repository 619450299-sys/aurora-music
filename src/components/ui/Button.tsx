import { forwardRef, type ButtonHTMLAttributes } from "react";
import { cn } from "@/lib/utils";

type Variant = "dark" | "accent" | "glass" | "ghost" | "danger" | "soft";
type Size = "xs" | "sm" | "md" | "lg" | "icon" | "icon-sm";

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
}

const variants: Record<Variant, string> = {
  dark:
    "text-white bg-[linear-gradient(180deg,#2b2d3a,#191a22)] shadow-[0_12px_26px_-14px_rgba(20,21,28,0.75)] hover:brightness-110",
  accent:
    "text-white bg-[linear-gradient(180deg,var(--accent),var(--accent-deep))] shadow-[0_14px_30px_-14px_var(--accent-glow)] hover:brightness-[1.06]",
  glass:
    "text-ink bg-white/60 border border-white/70 shadow-[inset_0_1px_0_rgba(255,255,255,0.9),0_10px_20px_-16px_rgba(46,50,110,0.5)] hover:bg-white/80",
  soft: "text-accent-deep bg-accent-soft hover:bg-[color-mix(in_srgb,var(--accent)_18%,white)]",
  ghost: "text-ink-2 hover:text-ink hover:bg-white/55",
  danger: "text-[#B71F35] bg-[rgba(240,67,92,0.12)] hover:bg-[rgba(240,67,92,0.18)]",
};

const sizes: Record<Size, string> = {
  xs: "h-7 px-2.5 text-[11px] gap-1 rounded-[10px]",
  sm: "h-8 px-3 text-[12px] gap-1.5 rounded-[12px]",
  md: "h-10 px-4 text-[13px] gap-2 rounded-ctl",
  lg: "h-12 px-5 text-[14px] gap-2 rounded-[16px]",
  icon: "h-10 w-10 rounded-ctl",
  "icon-sm": "h-8 w-8 rounded-[11px]",
};

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant = "glass", size = "md", ...props }, ref) => (
    <button
      ref={ref}
      className={cn(
        "inline-flex select-none items-center justify-center font-semibold tracking-[0.01em]",
        "transition-[transform,background,box-shadow,filter] duration-200 ease-soft press",
        "disabled:opacity-45 disabled:pointer-events-none outline-none",
        "focus-visible:ring-2 focus-visible:ring-[var(--accent-soft)]",
        variants[variant],
        sizes[size],
        className
      )}
      {...props}
    />
  )
);
Button.displayName = "Button";
