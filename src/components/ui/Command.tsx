import { useEffect, useRef, type ReactNode } from "react";
import { cn } from "@/lib/utils";

/**
 * shadcn/ui 风格 Command：一个键盘可导航的列表容器。
 *
 * 只做三件事：上下键移动、回车确认、滚动把选中项带进视野。
 * 输入框由调用方放在 `<CommandInput>` 里自己管（搜索是异步的，
 * 不在这里做过滤 —— 过滤在后端，列表已经是结果）。
 */

export interface CommandProps {
  children: ReactNode;
  /** 当前高亮的项索引，-1 = 无 */
  selected: number;
  /** 项数量，用于上下键边界 */
  count: number;
  onSelect(index: number): void;
  /** 回车确认 */
  onConfirm(index: number): void;
  className?: string;
}

export function Command({ children, selected, count, onSelect, onConfirm, className }: CommandProps) {
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (count === 0) return;
      const target = e.target as HTMLElement | null;
      const typing = target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA");
      if (e.key === "ArrowDown") {
        // 输入框里也允许上下选，但左右键留给光标
        e.preventDefault();
        onSelect(selected < 0 ? 0 : Math.min(count - 1, selected + 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        onSelect(selected <= 0 ? 0 : selected - 1);
      } else if (e.key === "Enter") {
        // 输入框里的回车交给输入框自己（触发搜索），列表里才确认
        if (typing && selected < 0) return;
        if (selected >= 0) {
          e.preventDefault();
          onConfirm(selected);
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, count, onSelect, onConfirm]);

  // 键盘移动后把选中项滚进视野
  useEffect(() => {
    if (selected < 0) return;
    const el = listRef.current?.querySelector<HTMLElement>(`[data-index="${selected}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  return (
    <div ref={listRef} role="listbox" className={cn("flex flex-col gap-1", className)}>
      {children}
    </div>
  );
}

export function CommandItem({
  index,
  selected,
  onHover,
  onRun,
  children,
  className,
  disabled,
}: {
  index: number;
  selected: boolean;
  onHover(): void;
  onRun(): void;
  children: ReactNode;
  className?: string;
  disabled?: boolean;
}) {
  return (
    <div
      role="option"
      aria-selected={selected}
      data-index={index}
      data-selected={selected ? "true" : "false"}
      onMouseEnter={disabled ? undefined : onHover}
      // 行内如果有自己的按钮（如「更多」），点击它不该触发整行的 onRun。
      // 在容器这一层判断最可靠 —— 子元素的 stopPropagation 会因为
      // preventDefault / React 合成事件的细节而失效。
      onClick={(e) => {
        if (disabled) return;
        const t = e.target as HTMLElement | null;
        if (t?.closest("[data-row-action]")) return;
        onRun();
      }}
      className={cn(
        "flex cursor-pointer items-center gap-2.5 rounded-[11px] px-2.5 py-2 transition-colors duration-150",
        disabled && "cursor-not-allowed opacity-55",
        selected ? "bg-white/85 shadow-[inset_0_1px_0_rgba(255,255,255,0.9)]" : "hover:bg-white/45",
        className
      )}
    >
      {children}
    </div>
  );
}
