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
  push(message: string, kind?: ToastKind): void;
  dismiss(id: number): void;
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
  dismiss(id) {
    set((s) => ({ items: s.items.filter((t) => t.id !== id) }));
  },
}));

export const toast = {
  info: (m: string) => useToasts.getState().push(m, "info"),
  success: (m: string) => useToasts.getState().push(m, "success"),
  error: (m: string) => useToasts.getState().push(m, "error"),
};
