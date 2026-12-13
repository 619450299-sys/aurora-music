import { create } from "zustand";
import { api } from "@/lib/api";

type Values = Record<string, unknown>;

const pending = new Map<string, number>();

interface SettingsState {
  values: Values;
  hydrate(values: Values): void;
  get<T>(key: string, fallback: T): T;
  set(key: string, value: unknown): void;
  /**
   * 立刻把还在防抖队列里的设置写盘，并等它们发完。
   *
   * 关闭窗口前必须调：`set()` 有 320ms 尾随防抖，
   * 用户拖完音量/窗口大小马上点关闭，最后一次改动就丢了。
   * 而主窗口一关，Rust 侧会直接退出进程，之后再没有机会补写。
   */
  flush(): Promise<void>;
}

export const useSettings = create<SettingsState>((set, get) => ({
  values: {},
  hydrate(values) {
    set({ values });
  },
  get<T>(key: string, fallback: T): T {
    const v = get().values[key];
    return (v === undefined || v === null ? fallback : v) as T;
  },
  set(key, value) {
    set((s) => ({ values: { ...s.values, [key]: value } }));
    // 拖动滑块时值变化非常密集，做尾随防抖，避免频繁写盘
    const timer = pending.get(key);
    if (timer) window.clearTimeout(timer);
    pending.set(
      key,
      window.setTimeout(() => {
        pending.delete(key);
        void api.setSetting(key, value).catch(() => {});
      }, 320)
    );
  },
  async flush() {
    if (pending.size === 0) return;
    const jobs: Promise<unknown>[] = [];
    pending.forEach((timer, key) => {
      window.clearTimeout(timer);
      jobs.push(api.setSetting(key, get().values[key]).catch(() => undefined));
    });
    pending.clear();
    await Promise.all(jobs);
  },
}));


