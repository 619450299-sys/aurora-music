import {
  CheckCircle2,
  Download,
  ExternalLink,
  FolderOpen,
  Loader2,
  Rocket,
  Sparkles,
  TriangleAlert,
  X,
} from "lucide-react";
import { useState, useSyncExternalStore } from "react";
import { api } from "@/lib/api";
import type { UpdateCheck } from "@/lib/types";
import { Button } from "./ui/Button";

/**
 * 版本更新提示内容（放进 `AnchorPopover` 里用）。
 *
 * ## 为什么是「提示」而不是「自动安装」
 *
 * 项目口径：**稳定 > 本地播放 > 网络下载**。自动升级（L3）要承担
 * 私钥泄露致命风险、升级中断导致打不开、独占播放中被杀、无法回滚。
 * 而它只换来「省掉下载 + 双击」两步。
 *
 * 所以这里**只做三件事**：告诉有新版、列出改了什么、给下载入口（软件内下载安装包到本地，
 * 不自动安装、不重启；装不装、什么时候装，用户自己决定）。
 *
 * ## 为什么点「查看更新」是打开浏览器
 *
 * 用 `open_external` 交给系统浏览器：用户在浏览器里能看到完整的
 * Release 页面（截图、说明、历史版本），比内置一个下载器更透明，
 * 也不需要在应用内处理安装文件。
 */
// ---------------------------------------------------------------- 更新下载状态（模块级）
//
// 🔴 下载必须**独立于弹窗生命周期**：提示窗口关闭/卸载时下载不能中止。
//    所以状态放模块级 + 订阅（useSyncExternalStore），弹窗只是「读状态」的视图；
//    重新打开弹窗还能看到进度 / 已下载路径 / 失败原因。
export type UpdateDlState =
  | { state: "idle" }
  | { state: "downloading"; done: number; total: number; percent: number }
  | { state: "done"; path: string; latest?: string }
  | { state: "error"; msg: string };

/** 最近一次"有新版本"的检查结果（标题栏收到事件时缓存），供关于页直接展示而不用重新检查 */
let cachedUpdate: UpdateCheck | null = null;
const cachedUpdateListeners = new Set<() => void>();
export function setCachedUpdate(u: UpdateCheck | null) {
  cachedUpdate = u;
  for (const fn of cachedUpdateListeners) fn();
}
export function getCachedUpdate(): UpdateCheck | null {
  return cachedUpdate;
}
export function onCachedUpdate(fn: () => void): () => void {
  cachedUpdateListeners.add(fn);
  return () => cachedUpdateListeners.delete(fn);
}

let dlState: UpdateDlState = { state: "idle" };
const dlListeners = new Set<() => void>();
function setDlState(next: UpdateDlState) {
  dlState = next;
  for (const fn of dlListeners) fn();
}
function subscribeDl(fn: () => void) {
  dlListeners.add(fn);
  return () => dlListeners.delete(fn);
}
function getDlState(): UpdateDlState {
  return dlState;
}

/** 开始下载新版本安装包（幂等：已在下载就不重复发）。不依赖任何组件的挂载状态。 */
export async function startUpdateDownload(url: string, latest?: string, sha256?: string): Promise<void> {
  if (dlState.state === "downloading") return;
  setDlState({ state: "downloading", done: 0, total: 0, percent: 0 });
  let unlisten: (() => void) | undefined;
  try {
    const { listen } = await import("@tauri-apps/api/event");
    unlisten = await listen<{ done: number; total: number; percent: number }>(
      "update-download-progress",
      (e) => {
        if (dlState.state !== "downloading") return;
        const p = e.payload || { done: 0, total: 0, percent: 0 };
        setDlState({
          state: "downloading",
          done: Number(p.done) || 0,
          total: Number(p.total) || 0,
          percent: Number(p.percent) || 0,
        });
      }
    );
  } catch {
    unlisten = undefined;
  }
  try {
    const r = await api.updateDownload(url, undefined, sha256);
    setDlState({ state: "done", path: r.path, latest });
  } catch (e) {
    setDlState({ state: "error", msg: String((e as Error).message || e) });
  } finally {
    unlisten?.();
  }
}

/** 启动已下载的安装程序（等价于用户双击 exe；非静默，后续由用户自己操作） */
export async function startUpdateInstall(path: string): Promise<{ ok: boolean; msg?: string }> {
  try {
    await api.updateInstall(path);
    return { ok: true };
  } catch (e) {
    return { ok: false, msg: String((e as Error).message || e) };
  }
}

/** 订阅下载状态（组件用） */
export function useUpdateDlState(): UpdateDlState {
  return useSyncExternalStore(subscribeDl, getDlState, getDlState);
}

export function UpdateNotice({
  data,
  onClose,
}: {
  data: UpdateCheck;
  onClose(): void;
}) {
  const dl = useUpdateDlState();

  if (data.check !== "update") return null;

  const startDownload = () => {
    if (data.check !== "update" || !data.setupUrl) return;
    void startUpdateDownload(data.setupUrl, data.latest, data.setupSha256);
  };
  const [installMsg, setInstallMsg] = useState<string | null>(null);
  const [installed, setInstalled] = useState(false);
  const doInstall = async () => {
    if (dl.state !== "done") return;
    setInstallMsg(null);
    const r = await startUpdateInstall(dl.path);
    if (r.ok) {
      setInstalled(true);
      setInstallMsg("已启动安装程序，请按向导完成安装；安装完成后重新打开本软件即可。");
    } else {
      setInstallMsg(`启动安装程序失败：${r.msg}`);
    }
  };

  return (
    <div className="flex flex-col">
      {/* 头部 */}
      <div className="flex items-start gap-2.5 px-4 pb-3 pt-4">
        <div className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[9px] bg-accent/12">
          <Sparkles size={14} className="text-accent" />
        </div>
        <div className="min-w-0 flex-1">
          <p className="text-[12.5px] font-semibold text-ink">
            有新版本 {data.latest}
          </p>
          <p className="mt-0.5 text-[10.5px] text-ink-3">
            当前版本 {data.current}
            {data.published && ` · ${formatDate(data.published)}`}
          </p>
        </div>
        <button
          onClick={onClose}
          aria-label="关闭"
          className="-mr-1 -mt-1 shrink-0 rounded-[7px] p-1 text-ink-3 transition hover:bg-white/60 hover:text-ink"
        >
          <X size={13} />
        </button>
      </div>

      {/* 更新说明 */}
      {data.notes && (
        <div className="mx-4 mb-3 max-h-52 overflow-y-auto rounded-inner border border-white/50 bg-white/45 p-2.5">
          <pre className="whitespace-pre-wrap font-sans text-[10.5px] leading-relaxed text-ink-2">
            {data.notes}
          </pre>
        </div>
      )}

      {/* 下载状态 */}
      {dl.state !== "idle" && (
        <div className="mx-4 mb-2 rounded-inner border border-white/50 bg-white/45 px-2.5 py-1.5 text-[10px] leading-relaxed text-ink-2">
          {dl.state === "downloading" && (
            <div>
              <span className="flex items-center gap-1.5">
                <Loader2 size={11} className="animate-spin" />
                正在下载安装包…
                {dl.total > 0 && (
                  <span className="tabular-nums text-ink-2">
                    {dl.percent}% · {fmtBytes(dl.done)} / {fmtBytes(dl.total)}
                  </span>
                )}
              </span>
              <div className="mt-1.5 h-[5px] w-full overflow-hidden rounded-full bg-black/10">
                <div
                  className="h-full rounded-full bg-accent transition-[width] duration-200"
                  style={{ width: dl.total > 0 ? `${Math.min(100, dl.percent)}%` : "35%" }}
                />
              </div>
              <span className="mt-1 block text-[9.5px] text-ink-3">
                关闭此窗口不会中断，完成后标题栏会亮红点提醒
              </span>
            </div>
          )}
          {dl.state === "done" && (
            <span className="flex items-start gap-1.5 text-[#0F7A5F]">
              <CheckCircle2 size={11} className="mt-0.5 shrink-0" />
              <span className="min-w-0 break-all">
                已下载到本地：{dl.path}
              </span>
            </span>
          )}
          {dl.state === "error" && (
            <span className="flex items-start gap-1.5 text-[#B71F35]">
              <TriangleAlert size={11} className="mt-0.5 shrink-0" /> 下载失败：{dl.msg}
            </span>
          )}
        </div>
      )}
      {installMsg && (
        <p
          className={
            "mx-4 mb-2 rounded-inner border border-white/50 bg-white/45 px-2.5 py-1.5 text-[10px] leading-relaxed " +
            (installed ? "text-[#0F7A5F]" : "text-[#B71F35]")
          }
        >
          {installMsg}
        </p>
      )}

      {/* 底部：两行布局 —— 主操作（下载/安装/所在文件夹）占一行，次操作（稍后/浏览器）占一行，
          每行按钮不换行（whitespace-nowrap）。弹窗宽度也加宽，文字不会再折成两行。 */}
      <div className="space-y-2 border-t border-white/50 px-4 py-3">
        {dl.state === "done" ? (
          <div className="flex items-center gap-2">
            <Button
              size="sm"
              variant="ghost"
              className="flex-1 whitespace-nowrap"
              onClick={() => {
                void api.revealPath(dl.path).catch(() => {});
              }}
            >
              <FolderOpen size={12} /> 打开所在文件夹
            </Button>
            <Button
              size="sm"
              className="flex-1 whitespace-nowrap"
              disabled={installed}
              onClick={() => void doInstall()}
            >
              <Rocket size={12} /> {installed ? "安装程序已启动" : "立即安装"}
            </Button>
          </div>
        ) : (
          <Button
            size="sm"
            className="w-full whitespace-nowrap"
            disabled={dl.state === "downloading" || !data.setupUrl}
            title={!data.setupUrl ? "该 Release 未提供安装包资产" : `下载 ${data.setupUrl.split("/").pop()}`}
            onClick={startDownload}
          >
            {dl.state === "downloading" ? (
              <Loader2 size={12} className="animate-spin" />
            ) : (
              <Download size={12} />
            )}
            {dl.state === "downloading" ? "下载中…" : "下载新版安装包"}
          </Button>
        )}
        <div className="flex items-center gap-2">
          <Button size="sm" variant="ghost" className="flex-1 whitespace-nowrap" onClick={onClose}>
            稍后
          </Button>
          <Button
            size="sm"
            variant="ghost"
            className="flex-1 whitespace-nowrap"
            onClick={() => {
              void api.openExternal(data.url).catch(() => {});
              onClose();
            }}
          >
            <ExternalLink size={12} /> 打开浏览器
          </Button>
        </div>
      </div>
    </div>
  );
}

/** 字节 → 人类可读 */
function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** ISO8601 → `2026-12-14` */
function formatDate(iso: string): string {
  const d = iso.slice(0, 10);
  return /^\d{4}-\d{2}-\d{2}$/.test(d) ? d : "";
}

/** 用一个图标版本，供「关于」页手动检查时复用视觉 */
export function UpdateBadge({ onClick }: { onClick(): void }) {
  return (
    <button
      onClick={onClick}
      className="flex items-center gap-1 rounded-[6px] bg-accent/12 px-1.5 py-0.5 text-[9px] font-medium text-accent transition hover:bg-accent/20"
    >
      <Download size={9} />
      可更新
    </button>
  );
}
