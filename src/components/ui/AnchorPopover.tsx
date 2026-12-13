import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/utils";

/**
 * 锚点弹出面板 —— "液体感"从触发按钮里长出来 / 缩回去。
 *
 * 全部用 CSS transition 实现，不引入动画库：
 *  · transform-origin 精确落在**触发按钮中心**（JS 算好写进 --ox/--oy）
 *  · 展开 scale 0.62 → 1，overshoot 曲线 cubic-bezier(0.34,1.56,0.64,1)
 *  · 收起 scale 1 → 0.62，先加速后急收 cubic-bezier(0.4,0,1,1)
 *  · border-radius 26px ↔ 20px，模拟"口子被撑开 / 收拢"
 *  · opacity 与 scale 错峰：展开时 opacity 先完成（200ms vs 300ms），
 *    收起时 opacity 延迟 70ms 才开始降 —— 形状先缩，再消失
 *  · filter blur(2px) ↔ blur(0) 一点点表面张力，不做 metaball
 *
 * 卸载时机：等 transform 的 transitionend 才从 DOM 移除，动画不会被 display:none 截断。
 *
 * 弹出方向由按钮位置决定：按钮在窗口下半部 → 向上弹；上半部 → 向下弹并水平避开
 * 按钮右侧。否则面板会盖住触发按钮，"再点一次收起"就失效了。
 */
export function AnchorPopover({
  open,
  onClose,
  anchor,
  width = 560,
  gap = 10,
  children,
  className,
  label,
}: {
  open: boolean;
  onClose(): void;
  /** 触发按钮；为空时落到视口右下角 */
  anchor: HTMLElement | null;
  width?: number;
  /** 面板与按钮之间的间距 */
  gap?: number;
  children: ReactNode;
  className?: string;
  label?: string;
}) {
  const [mounted, setMounted] = useState(false);
  const [phase, setPhase] = useState<"out" | "in">("out");
  const [pos, setPos] = useState<{
    left: number;
    top: number;
    ox: number;
    oy: number;
    maxH: number;
  } | null>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const anchorRef = useRef(anchor);
  anchorRef.current = anchor;

  /** 定位 + 算 transform-origin（origin 允许落在元素外，这里正好是按钮中心） */
  const lastKey = useRef("");
  const place = useCallback(() => {
    const el = boxRef.current;
    if (!el) return;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const w = el.offsetWidth;
    const a = anchorRef.current?.getBoundingClientRect();
    const aTop = a ? a.top : vh - 120;
    const aBottom = a ? a.bottom : vh - 60;
    const aRight = a ? a.right : vw - 40;
    const cx = a ? a.left + a.width / 2 : vw - 24;
    const aH = a ? a.height : 28;
    const up = aTop + aH / 2 > vh / 2;

    let maxH: number;
    let top: number;
    let left: number;

    if (up) {
      // 上方可用高度 = 按钮上沿的视口 y；下限给 320，宁可滚动也别出界
      maxH = Math.max(320, Math.min(aTop - gap - 12, vh - 24));
      const h = Math.min(el.offsetHeight, maxH);
      top = aTop - gap - h;
      if (top < 12) top = 12;
      left = cx - w * 0.78;
    } else {
      maxH = Math.max(320, Math.min(vh - aBottom - gap - 12, vh - 24));
      top = aBottom + gap;
      // 水平避开按钮，别把触发按钮盖住
      left = Math.max(aRight + 10, cx - w * 0.2);
    }

    left = Math.max(12, Math.min(left, vw - w - 12));
    if (top + Math.min(el.offsetHeight, maxH) > vh - 12) {
      top = Math.max(12, vh - 12 - Math.min(el.offsetHeight, maxH));
    }

    const ox = cx - left;
    const oy = aTop + aH / 2 - top;

    const key = `${left}|${top}|${ox}|${oy}|${maxH}`;
    if (key === lastKey.current) return;
    lastKey.current = key;
    setPos({ left, top, ox, oy, maxH });
  }, [gap]);

  const phaseRef = useRef<"out" | "in">("out");

  useEffect(() => {
    if (!open) {
      // 触发收起动画，等 transitionend 再卸载
      if (mounted) setPhase("out");
      return;
    }
    if (!mounted) {
      setMounted(true);
      return;
    }
    // 收起动画还没播完又被点开：直接反转回 in，别停在缩小状态
    if (phaseRef.current === "out") {
      const id = requestAnimationFrame(() => setPhase("in"));
      return () => cancelAnimationFrame(id);
    }
  }, [open, mounted]);

  useEffect(() => {
    phaseRef.current = phase;
  }, [phase]);

  useLayoutEffect(() => {
    if (!mounted) return;
    // 两帧各测一次：第一帧拿到自然高度，应用 max-height 后第二帧修正位置
    let inner = 0;
    const outer = requestAnimationFrame(() => {
      place();
      inner = requestAnimationFrame(() => {
        place();
        setPhase("in");
      });
    });
    return () => {
      cancelAnimationFrame(outer);
      if (inner) cancelAnimationFrame(inner);
    };
  }, [mounted, place]);

  // 视口变化时重算（面板尺寸变了 origin 也要重算）
  useEffect(() => {
    if (!mounted) return;
    const onResize = () => place();
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [mounted, place]);

  // 点外部 / Esc 关闭；点触发按钮本身交回给按钮自己的 toggle，否则会「关掉又开」
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (boxRef.current?.contains(t)) return;
      // 任何标了 data-popover-anchor 的触发按钮都不算"外部"，
      // 否则 mousedown 关掉、紧接着的 click 又打开，表现为点了没反应
      if (t instanceof HTMLElement && t.closest("[data-popover-anchor]")) return;
      onClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, onClose]);

  const onTransitionEnd = (e: React.TransitionEvent) => {
    if (e.target !== boxRef.current) return;
    // transform 是三道过渡里最长的，等它结束才卸 —— 动画不会被截断
    if (e.propertyName === "transform" && phase === "out") {
      setMounted(false);
      setPos(null);
    }
  };

  if (!mounted) return null;

  return createPortal(
    <>
      {/* 与设置弹窗同一层遮罩：玻璃要压在模糊的底上才有厚度，
          直接浮在壁纸/歌词上会显"薄、发飘"。这里点遮罩即关闭（不拦事件）。 */}
      <div
        data-phase={phase}
        aria-hidden
        onClick={onClose}
        className="anchor-scrim fixed inset-0 z-[129] bg-[rgba(28,30,54,0.28)] backdrop-blur-[6px]"
      />
      <div
        ref={boxRef}
        role="dialog"
        aria-label={label}
        data-phase={phase}
        onTransitionEnd={onTransitionEnd}
        className={cn(
          // 与设置弹窗同一套外观：rounded-panel(34px) + glass + 同一档投影，
          // 否则浮层会比对话框"薄一层"，看着不像同一个产品
          "anchor-pop glass z-[130] flex flex-col overflow-hidden rounded-panel",
          "shadow-[0_50px_100px_-40px_rgba(30,32,80,0.65)]",
          className
        )}
        style={{
          width,
          maxHeight: pos?.maxH,
          left: pos?.left ?? -9999,
          top: pos?.top ?? -9999,
          ["--ox" as string]: `${pos?.ox ?? 0}px`,
          ["--oy" as string]: `${pos?.oy ?? 0}px`,
        }}
      >
        {children}
      </div>
    </>,
    document.body
  );
}
