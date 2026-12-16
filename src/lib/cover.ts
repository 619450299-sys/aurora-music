import { create } from "zustand";
import { api } from "@/lib/api";

/**
 * 封面解析：**前端只消费 data: URL**。
 *
 * 三条来源，对外完全一致：
 * - `local`：本地文件内嵌封面（Rust 侧 lofty 读出 base64）
 * - `remote`：远程 URL（后端代取，带 Referer / 认证，避免 img 直连 403）
 * - `none`：确实没有图 → 交给 AvatarFallback 用首字母兜底
 *
 * 为什么集中在这里而不是各组件各自 invoke：
 * 1. 同一个封面在播放栏、队列、下载面板同时出现，必须共用一次请求
 * 2. Tauri IPC 是异步的，组件卸载后 setState 会炸 —— 缓存 + 订阅更安全
 */

export type CoverSource = "local" | "remote" | "none";

export interface CoverEntry {
  /** data: URL；`none` 时为 undefined */
  url?: string;
  source: CoverSource;
  /** 正在请求 */
  loading: boolean;
}

interface CoverState {
  entries: Record<string, CoverEntry>;
  /** 本地文件封面（按文件路径） */
  loadLocal(path: string, meta?: { name?: string; artist?: string; album?: string }): void;
  /** 远程封面（按 URL + Referer） */
  loadRemote(url: string, referer?: string): void;
}

/** 确认没有封面 / 请求失败过的 key：不再重复请求（否则每次渲染都打一次 IPC） */
const negative = new Set<string>();
/** 已经在飞的请求 */
const inflight = new Set<string>();

const EMPTY: CoverEntry = { source: "none", loading: false };

export const useCovers = create<CoverState>((set, get) => ({
  entries: {},

  loadLocal(path, meta) {
    const key = `local:${path}`;
    if (!path) return;
    const cur = get().entries[key];
    if (cur && (cur.loading || cur.url)) return;
    if (inflight.has(key) || negative.has(key)) return;
    inflight.add(key);
    set((s) => ({
      entries: { ...s.entries, [key]: { source: "local", loading: true } },
    }));
    // 🔴 必须 catch：失败静默会让封面永远转圈，且看不到任何线索
    // 先把「内嵌封面」与「自定义音源 local 源的 pic」并行拿：内嵌优先，没有就用脚本返回的图。
    const fromEmbed = api.trackCover(path).catch((e) => {
      console.warn(`[cover] 读取本地封面失败 ${path}:`, e);
      return null;
    });
    const fromSrc = meta
      ? api
          .sourcesLocalPic(meta.name || "", meta.artist || "", meta.album || "", path)
          .catch(() => null)
      : Promise.resolve(null);
    Promise.all([fromEmbed, fromSrc])
      .then(([cover, srcCover]) => {
        const pick = cover?.dataBase64 ? cover : srcCover;
        set((s) => ({
          entries: {
            ...s.entries,
            [key]: pick?.dataBase64
              ? {
                  url: `data:${pick.mime || "image/jpeg"};base64,${pick.dataBase64}`,
                  source: "local",
                  loading: false,
                }
              : { source: "none", loading: false },
          },
        }));
        if (!pick?.dataBase64) negative.add(key);
      })
      .finally(() => inflight.delete(key));
  },

  loadRemote(url, referer = "") {
    if (!url) return;
    const key = `remote:${url}`;
    const cur = get().entries[key];
    if (cur && (cur.loading || cur.url)) return;
    if (inflight.has(key) || negative.has(key)) return;
    inflight.add(key);
    set((s) => ({
      entries: { ...s.entries, [key]: { source: "remote", loading: true } },
    }));
    api
      .remoteCover(url, referer)
      .then((cover) => {
        set((s) => ({
          entries: {
            ...s.entries,
            [key]: cover?.dataBase64
              ? {
                  url: `data:${cover.mime || "image/jpeg"};base64,${cover.dataBase64}`,
                  source: "remote",
                  loading: false,
                }
              : { source: "none", loading: false },
          },
        }));
        if (!cover?.dataBase64) negative.add(key);
      })
      .catch((e) => {
        console.warn(`[cover] 远程封面失败 ${url}:`, e);
        negative.add(key);
        set((s) => ({
          entries: { ...s.entries, [key]: { source: "none", loading: false } },
        }));
      })
      .finally(() => inflight.delete(key));
  },
}));

export function coverEntryForLocal(path: string): CoverEntry {
  const key = `local:${path}`;
  return useCovers.getState().entries[key] ?? EMPTY;
}

export function coverEntryForRemote(url: string): CoverEntry {
  const key = `remote:${url}`;
  return useCovers.getState().entries[key] ?? EMPTY;
}

/** 组件里用：订阅一条封面记录，并在首次渲染时触发加载 */
/** 在线歌补全封面后：清掉该路径的负缓存/旧条目，让组件重新拉一次封面 */
export function invalidateLocalCover(path: string) {
  if (!path) return;
  const key = `local:${path}`;
  negative.delete(key);
  useCovers.setState((s) => {
    const next = { ...s.entries };
    delete next[key];
    return { entries: next };
  });
}

export function useLocalCover(
  path: string | undefined,
  meta?: { name?: string; artist?: string; album?: string }
): CoverEntry {
  const entry = useCovers((s) => (path ? s.entries[`local:${path}`] ?? EMPTY : EMPTY));
  const load = useCovers((s) => s.loadLocal);
  if (path && !entry.url && !entry.loading && !negative.has(`local:${path}`)) {
    // 在渲染中触发是安全的：loadLocal 里做了 inflight 去重
    queueMicrotask(() => load(path, meta));
  }
  return entry;
}

export function useRemoteCover(url: string | undefined, referer?: string): CoverEntry {
  const entry = useCovers((s) => (url ? s.entries[`remote:${url}`] ?? EMPTY : EMPTY));
  const load = useCovers((s) => s.loadRemote);
  if (url && !entry.url && !entry.loading && !negative.has(`remote:${url}`)) {
    queueMicrotask(() => load(url, referer));
  }
  return entry;
}
