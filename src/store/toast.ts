import { create } from "zustand";

export type ToastKind = "info" | "success" | "error";

export interface Toast {
  id: number;
  kind: ToastKind;
  message: string;
  /** 相同消息连续出现时的次数（合并成一条，不刷屏） */
  count: number;
}

interface ToastState {
  items: Toast[];
  /** 屏幕中央提示（用户正在操作时容易漏掉底部 toast） */
  centerItems: Toast[];
  push(message: string, kind?: ToastKind): void;
  pushCenter(message: string, kind?: ToastKind): void;
  dismiss(id: number): void;
  dismissCenter(id: number): void;
}

let seq = 0;

export const useToasts = create<ToastState>((set) => ({
  items: [],
  push(message, kind = "info") {
    // 🔴 相同文案 + 同类型不新增，只把计数 +1。
    // 之前连续触发同一个错误会堆四条一样的提示，把界面糊住。
    const list = useToasts.getState().items;
    const dup = list.find((t) => t.message === message && t.kind === kind);
    if (dup) {
      set((s) => ({
        items: s.items.map((t) =>
          t.id === dup.id ? { ...t, count: t.count + 1 } : t
        ),
      }));
      return;
    }
    const id = ++seq;
    set((s) => ({ items: [...s.items, { id, kind, message, count: 1 }].slice(-3) }));
    window.setTimeout(() => {
      set((s) => ({ items: s.items.filter((t) => t.id !== id) }));
    }, kind === "error" ? 5200 : 3200);
  },
  centerItems: [],
  pushCenter(message, kind = "info") {
    const id = ++seq;
    set((s) => {
      const dup = s.centerItems.find((t) => t.message === message && t.kind === kind);
      if (dup) {
        return { centerItems: s.centerItems.map((t) => (t.id === dup.id ? { ...t, count: t.count + 1 } : t)) };
      }
      return { centerItems: [...s.centerItems, { id, kind, message, count: 1 }].slice(-2) };
    });
    window.setTimeout(() => {
      set((s) => ({ centerItems: s.centerItems.filter((t) => t.id !== id) }));
    }, kind === "error" ? 4200 : 2600);
  },
  dismiss(id) {
    set((s) => ({ items: s.items.filter((t) => t.id !== id) }));
  },
  dismissCenter(id) {
    set((s) => ({ centerItems: s.centerItems.filter((t) => t.id !== id) }));
  },
}));

export const toast = {
  info: (m: string) => useToasts.getState().push(m, "info"),
  success: (m: string) => useToasts.getState().push(m, "success"),
  error: (m: string) => useToasts.getState().push(m, "error"),
  /** 屏幕中央提示（搜索页「在线收听」等操作结果用，确保用户能看见） */
  center: {
    info: (m: string) => useToasts.getState().pushCenter(m, "info"),
    success: (m: string) => useToasts.getState().pushCenter(m, "success"),
    error: (m: string) => useToasts.getState().pushCenter(m, "error"),
  },
};
