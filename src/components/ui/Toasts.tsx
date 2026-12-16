import { AnimatePresence, motion } from "framer-motion";
import { Check, Info, TriangleAlert, X } from "lucide-react";
import { createPortal } from "react-dom";
import { useToasts } from "@/store/toast";

const iconOf = {
  info: <Info size={14} strokeWidth={2.2} />,
  success: <Check size={14} strokeWidth={2.6} />,
  error: <TriangleAlert size={14} strokeWidth={2.2} />,
};

export function Toasts() {
  const items = useToasts((s) => s.items);
  const centerItems = useToasts((s) => s.centerItems);
  const dismiss = useToasts((s) => s.dismiss);
  const dismissCenter = useToasts((s) => s.dismissCenter);

  return createPortal(
    <>
      {/* 屏幕中央提示（搜索页在线收听等）：正在操作时底部 toast 容易被漏掉 */}
      <div className="pointer-events-none fixed inset-0 z-[9999] flex items-center justify-center">
        <div className="flex w-[min(420px,80vw)] flex-col items-center gap-2">
          <AnimatePresence initial={false}>
            {centerItems.map((t) => (
              <motion.div
                key={t.id}
                layout
                initial={{ opacity: 0, y: 10, scale: 0.94 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                exit={{ opacity: 0, scale: 0.94 }}
                transition={{ type: "spring", stiffness: 400, damping: 30 }}
                className="pointer-events-auto flex w-full items-center gap-2.5 rounded-[16px] glass px-4 py-3"
              >
                <span
                  className={
                    "flex h-7 w-7 shrink-0 items-center justify-center rounded-full " +
                    (t.kind === "error"
                      ? "bg-[rgba(240,67,92,0.16)] text-[#B71F35]"
                      : t.kind === "success"
                        ? "bg-[rgba(17,166,127,0.16)] text-[#0A6E55]"
                        : "bg-accent-soft text-accent-deep")
                  }
                >
                  {iconOf[t.kind]}
                </span>
                <span className="flex-1 text-[13px] font-semibold leading-snug text-ink">
                  {t.message}
                  {t.count > 1 && (
                    <span className="ml-1.5 rounded-full bg-white/70 px-1.5 py-[1px] text-[10px] font-bold text-ink-2">
                      ×{t.count}
                    </span>
                  )}
                </span>
                <button className="icon-btn h-6 w-6" onClick={() => dismissCenter(t.id)}>
                  <X size={12} strokeWidth={2.4} />
                </button>
              </motion.div>
            ))}
          </AnimatePresence>
        </div>
      </div>
      <div className="pointer-events-none fixed bottom-5 left-1/2 z-[9999] flex w-[min(560px,76vw)] -translate-x-1/2 flex-col-reverse items-center gap-2">
      <AnimatePresence initial={false}>
        {items.map((t) => (
          <motion.div
            key={t.id}
            layout
            initial={{ opacity: 0, y: 12, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 8, scale: 0.97 }}
            transition={{ type: "spring", stiffness: 420, damping: 32 }}
            className="pointer-events-auto flex w-full items-center gap-2.5 rounded-[16px] glass px-3.5 py-2.5"
          >
            <span
              className={
                "flex h-6 w-6 shrink-0 items-center justify-center rounded-full " +
                (t.kind === "error"
                  ? "bg-[rgba(240,67,92,0.16)] text-[#B71F35]"
                  : t.kind === "success"
                    ? "bg-[rgba(17,166,127,0.16)] text-[#0A6E55]"
                    : "bg-accent-soft text-accent-deep")
              }
            >
              {iconOf[t.kind]}
            </span>
            <span className="flex-1 text-[12.5px] font-medium leading-snug text-ink">
              {t.message}
              {t.count > 1 && (
                <span className="ml-1.5 rounded-full bg-white/70 px-1.5 py-[1px] text-[10px] font-bold text-ink-2">
                  ×{t.count}
                </span>
              )}
            </span>
            <button className="icon-btn h-6 w-6" onClick={() => dismiss(t.id)}>
              <X size={12} strokeWidth={2.4} />
            </button>
          </motion.div>
        ))}
      </AnimatePresence>
      </div>
    </>,
    document.body
  );
}
