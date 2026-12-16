import {
  CheckCheck,
  Disc3,
  Download,
  FileWarning,
  Files,
  Loader2,
  RefreshCw,
  Sparkles,
  Stethoscope,
  Tags,
  Trash2,
  Type,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { api } from "@/lib/api";
import type { HealthDimension, HealthDimKey, HealthIssue, HealthOverview } from "@/lib/types";
import { useApp } from "@/store/app";
import { usePlayer } from "@/store/player";
import { toast } from "@/store/toast";
import { Button } from "./ui/Button";
import { Dialog } from "./ui/Dialog";
import { RenamePanel } from "./RenamePanel";
import { cn } from "@/lib/utils";

const DIM_ICON: Record<HealthDimKey, React.ReactNode> = {
  missing: <FileWarning size={14} />,
  duplicate: <Files size={14} />,
  tags: <Tags size={14} />,
  quality: <Disc3 size={14} />,
  media: <Type size={14} />,
  naming: <Stethoscope size={14} />,
};

interface Props {
  open: boolean;
  onClose(): void;
  /** 从体检页「一键补全」跳到抓取器 */
  onEnrich(ids: string[]): void;
  /** 触发按钮，弹窗以它为锚点「长出来 / 缩回去」 */
  anchor?: HTMLElement | null;
}

/**
 * 曲库体检。
 *
 * 只读扫描，点哪个维度才算哪个（`health_detail`）。
 * 左侧是维度与计数，中间是问题明细，底部是批量操作。
 */
export function HealthDialog({ open, onClose, onEnrich, anchor }: Props) {
  const [overview, setOverview] = useState<HealthOverview | null>(null);
  const [loadingOverview, setLoadingOverview] = useState(false);
  const [active, setActive] = useState<HealthDimKey | null>(null);
  const [detail, setDetail] = useState<HealthDimension | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  /** 正在编辑改名的曲目 id 列表（null = 没在改名） */
  const [renaming, setRenaming] = useState<string[] | null>(null);

  const runOverview = useCallback(async () => {
    setLoadingOverview(true);
    try {
      const res = await api.healthScan();
      setOverview(res);
      // 同步红点状态：问题数 > 已忽略数量才亮（体检里看到的与红点口径一致）
      useApp.getState().syncHealthIssues(res.dims.reduce((n, d) => n + d.count, 0));
      // 默认打开第一个已有明细的维度（重复曲目后端会直接带回明细），
      // 否则打开第一个有问题的维度并现算
      const withItems = res.dims.find((d) => d.items.length > 0);
      if (withItems) {
        setActive(withItems.key);
        setDetail(withItems);
        setSelected(new Set());
      } else {
        const firstBad = res.dims.find((d) => d.count > 0);
        if (firstBad) {
          setActive(firstBad.key);
          setSelected(new Set());
          setLoadingDetail(true);
          void api
            .healthDetail(firstBad.key)
            .then(setDetail)
            .catch((e) => toast.error(`读取明细失败：${e}`))
            .finally(() => setLoadingDetail(false));
        } else {
          setActive(null);
          setDetail(null);
        }
      }
    } catch (e) {
      toast.error(`体检失败：${e}`);
    } finally {
      setLoadingOverview(false);
    }
  }, []);

  const loadDetail = async (key: HealthDimKey) => {
    setActive(key);
    setSelected(new Set());
    setLoadingDetail(true);
    try {
      const res = await api.healthDetail(key);
      setDetail(res);
    } catch (e) {
      toast.error(`读取明细失败：${e}`);
      setDetail(null);
    } finally {
      setLoadingDetail(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    setOverview(null);
    setActive(null);
    setDetail(null);
    setSelected(new Set());
    setRenaming(ids => (ids === null ? null : null));
    void runOverview();
  }, [open, runOverview]);

  const toggle = (id: string) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const allPicked = detail ? detail.items.length > 0 && selected.size === detail.items.length : false;
  const toggleAll = () => {
    if (!detail) return;
    setSelected(allPicked ? new Set() : new Set(detail.items.map((i) => i.id)));
  };

  const doEnrich = () => {
    const ids = selected.size > 0 ? [...selected] : (detail?.items.map((i) => i.id) ?? []);
    if (ids.length === 0) {
      toast.info("没有要补的曲目");
      return;
    }
    onEnrich(ids);
  };

  /**
   * 导出当前维度的问题清单为 CSV。
   *
   * 用 `save()` 让用户选位置（而不是直接写到某处）——
   * 导出是低频操作，用户通常要指定到一个方便找到的地方。
   * BOM 头必须有：Excel 打开无 BOM 的 UTF-8 CSV 会把中文显示成乱码。
   */
  const exportCsv = async () => {
    if (!detail || detail.items.length === 0) {
      toast.info("当前分类没有可导出的条目");
      return;
    }
    const esc = (v: string) => `"${(v ?? "").replace(/"/g, '""')}"`;
    const header = ["歌曲名", "歌手", "问题", "文件路径"].map(esc).join(",");
    const rows = detail.items.map((it) =>
      [it.title, it.artist, it.detail, it.path].map(esc).join(",")
    );
    const csv = "\uFEFF" + [header, ...rows].join("\r\n");

    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({
        defaultPath: `曲库体检-${detail.label}.csv`,
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
      if (!path) return;
      await api.writeTextFile(path, csv);
      toast.info(`已导出 ${detail.items.length} 条到 ${path.split(/[\\/]/).pop()}`);
    } catch (e) {
      toast.error(`导出失败：${e}`);
    }
  };

  const doRemove = async () => {
    const ids = selected.size > 0 ? [...selected] : [];
    if (ids.length === 0) {
      toast.info("先勾选要移出的曲目");
      return;
    }
    try {
      const snap = await api.removeSongs(ids);
      useApp.getState().applySnapshot(snap);
      const cur = usePlayer.getState().current();
      if (cur && ids.includes(cur.id)) usePlayer.getState().stop();
      toast.info(`已从音乐库移除 ${ids.length} 首（本地文件未动；在线歌缓存已一并清理）`);
      void runOverview();
    } catch (e) {
      toast.error(`移除失败：${e}`);
    }
  };

  /** 进入改名面板：有勾选就用勾选的，没勾选就用当前维度全部 */
  const doRename = () => {
    const ids = selected.size > 0 ? [...selected] : (detail?.items.map((i) => i.id) ?? []);
    if (ids.length === 0) {
      toast.info("没有要改名的曲目");
      return;
    }
    setRenaming(ids);
  };

  /**
   * 是否处于"正在编辑"状态。
   *
   * 🔴 改名面板是一个**独占的编辑会话**：它持有用户勾选的 id 列表和预演结果。
   *    如果此刻还能切维度 / 重新检查 / 关窗口，就会产生两种坏状态：
   *      ① 面板还开着，但 `detail` 变成了另一个维度 → 面板数据和底部按钮对不上
   *      ② 关窗口后改名面板的状态残留，下次打开看到上一次的预演结果
   *    所以编辑期间把**所有会改变上下文或离场的入口**全部禁用。
   *
   *    注意：不改 `pointer-events: none`，而是逐个 `disabled` ——
   *    前者会让整块区域变成"死区"，用户不知道发生了什么；
   *    按钮变灰 + 光标禁用态，是明确的"现在不能点"。
   */
  const editing = renaming !== null;

  const canEnrich = active === "media" || active === "tags";
  const canRemove = active === "duplicate" || active === "missing";
  const canRename = active === "naming";

  return (
    <Dialog
      open={open}
      anchor={anchor}
      // 🔴 编辑中拦截所有离场路径（Esc / 点遮罩 / 右上角 ×）。
      //    直接传 onClose 会让 Dim 的 `Escape` 处理器绕开按钮的 disabled，
      //    用户一按 Esc 就把正在编辑的面板丢掉了。
      onClose={() => {
        if (renaming !== null) {
          toast.info("请先在改名面板里点「取消」退出");
          return;
        }
        onClose();
      }}
      title="曲库体检"
      width={980}
      height="min(700px, calc(100dvh - 3rem))"
      bodyClassName="flex flex-col"
      footer={
        <>
          <span className="mr-auto text-[11px] text-ink-3">
            {overview ? `共 ${overview.total} 首` : ""}
            {detail && detail.items.length > 0 ? ` · 本类 ${detail.items.length} 首` : ""}
            {selected.size > 0 ? ` · 已选 ${selected.size}` : ""}
          </span>
          <Button
            variant="ghost"
            size="sm"
            disabled={editing || !detail || detail.items.length === 0}
            onClick={() => void exportCsv()}
            title="把当前分类的问题清单导出为 CSV"
          >
            <Download size={12} /> 导出 CSV
          </Button>
          <Button
            variant="ghost"
            size="sm"
            disabled={editing || loadingOverview}
            onClick={() => void runOverview()}
          >
            {loadingOverview ? <Loader2 size={12} className="animate-spin" /> : <RefreshCw size={12} />}
            重新检查
          </Button>
          {/* 忽略本次提醒：不计入红点（持久化已读数量，新增问题仍会重新亮起） */}
          <Button
            variant="ghost"
            size="sm"
            disabled={editing || !overview}
            onClick={() => {
              useApp.getState().dismissHealth();
              toast.info("已忽略本次提醒，新增问题时会再次提示");
            }}
            title="本次提示不再亮红点；之后新增的问题仍会提醒"
          >
            <CheckCheck size={12} /> 忽略本次提醒
          </Button>
          {canEnrich && (
            <Button variant="accent" size="sm" disabled={editing} onClick={doEnrich}>
              <Sparkles size={13} /> 一键补全
            </Button>
          )}
          {canRename && (
            <Button variant="accent" size="sm" disabled={editing} onClick={doRename}>
              <Type size={13} /> 批量改名
            </Button>
          )}
          {canRemove && (
            <Button
              variant="danger"
              size="sm"
              disabled={editing || selected.size === 0}
              onClick={() => void doRemove()}
            >
              <Trash2 size={13} /> 从音乐库移除
            </Button>
          )}
          <Button
            variant="ghost"
            size="sm"
            disabled={editing}
            onClick={onClose}
            title={editing ? "先退出改名（点面板里的「取消」）" : undefined}
          >
            关闭
          </Button>
        </>
      }
    >
      <div className="flex min-h-0 flex-1 gap-3">
        {/* 左：维度。
            编辑期间整体降透明 + 收起指针事件，明确表示"此刻不可切换"。
            用 opacity 而不是隐藏：让用户看到维度列表还在，只是暂时锁住，
            比突然消失更不容易困惑。 */}
        <div
          className={cn(
            "scroll-thin w-[210px] shrink-0 overflow-y-auto pr-1 transition-opacity duration-200",
            editing && "pointer-events-none opacity-40"
          )}
          aria-disabled={editing}
        >
          {!overview && loadingOverview && (
            <div className="flex flex-col items-center gap-2 py-10 text-ink-3">
              <Loader2 size={18} className="animate-spin" />
              <p className="text-[11.5px]">正在扫描音乐库…</p>
            </div>
          )}
          {overview?.dims.map((d) => (
            <button
              key={d.key}
              disabled={editing}
              onClick={() => void loadDetail(d.key)}
              className={cn(
                "mb-1 flex w-full items-center gap-2 rounded-[11px] px-2.5 py-2 text-left transition-colors disabled:cursor-not-allowed",
                active === d.key ? "bg-white/80 text-ink shadow-[0_6px_16px_-12px_rgba(30,32,80,0.6)]" : "text-ink-2 hover:bg-white/55"
              )}
            >
              <span className={cn("shrink-0", d.count > 0 ? "text-accent-deep" : "text-ink-3/60")}>
                {DIM_ICON[d.key]}
              </span>
              <span className="min-w-0 flex-1 truncate text-[12px] font-semibold">{d.label}</span>
              <span
                className={cn(
                  "shrink-0 rounded-full px-1.5 text-[10px] font-bold tabular-nums",
                  d.count > 0 ? "bg-[rgba(240,67,92,0.12)] text-[#B71F35]" : "text-ink-3/60"
                )}
              >
                {d.count}
              </span>
            </button>
          ))}
        </div>

        {/* 右：明细 / 改名面板 */}
        {renaming ? (
          <div className="flex min-h-0 min-w-0 flex-1 flex-col rounded-inner border border-white/60 bg-white/40 p-2.5">
            <div className="mb-1.5 flex shrink-0 items-center gap-2">
              <Type size={13} className="text-accent-deep" />
              <p className="text-[12px] font-semibold text-ink">批量改名</p>
              <p className="text-[10.5px] text-ink-3">共 {renaming.length} 首</p>
            </div>
            <RenamePanel
              ids={renaming}
              onDone={() => void runOverview()}
              onClose={() => setRenaming(null)}
            />
          </div>
        ) : (
        <div className="flex min-h-0 min-w-0 flex-1 flex-col rounded-inner border border-white/60 bg-white/40">
          <div className="flex shrink-0 items-center gap-2 border-b border-[var(--line)] px-3 py-2 text-[10px] font-semibold text-ink-3">
            <input
              type="checkbox"
              checked={allPicked}
              onChange={toggleAll}
              disabled={!detail || detail.items.length === 0}
              className="h-3.5 w-3.5 accent-[var(--accent)]"
            />
            <span className="min-w-0 flex-1">曲目</span>
            <span className="w-[160px] shrink-0">问题</span>
          </div>
          <div className="scroll-thin min-h-0 flex-1 overflow-y-auto p-1.5">
            {loadingDetail && (
              <div className="flex h-full items-center justify-center gap-2 text-ink-3">
                <Loader2 size={16} className="animate-spin" />
                <span className="text-[11.5px]">读取中…</span>
              </div>
            )}
            {!loadingDetail && detail && detail.items.length === 0 && (
              <div className="flex h-full flex-col items-center justify-center gap-1.5 text-center">
                <Stethoscope size={20} className="text-ink-3/50" strokeWidth={1.6} />
                <p className="text-[12px] font-medium text-ink-2">这一类没有问题</p>
              </div>
            )}
            {!loadingDetail &&
              detail?.items.map((it) => (
                <IssueRow
                  key={it.id}
                  item={it}
                  picked={selected.has(it.id)}
                  onToggle={() => toggle(it.id)}
                  verbosePath={active === "duplicate" || active === "missing"}
                />
              ))}
            {!loadingDetail && !detail && (
              <div className="flex h-full flex-col items-center justify-center gap-1.5 text-center">
                <Stethoscope size={20} className="text-ink-3/50" strokeWidth={1.6} />
                <p className="text-[12px] font-medium text-ink-2">左边选一个维度</p>
              </div>
            )}
          </div>
        </div>
        )}
      </div>
    </Dialog>
  );
}

/** 人类可读的文件大小 */
function fmtSize(bytes: number): string {
  if (!bytes) return "—";
  const mb = bytes / 1024 / 1024;
  if (mb >= 1) return `${mb.toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

/** 人类可读的时长 */
function fmtDur(ms: number): string {
  if (!ms) return "—";
  const total = Math.round(ms / 1000);
  const m = Math.floor(total / 60);
  const sec = total % 60;
  return `${m}:${String(sec).padStart(2, "0")}`;
}

function IssueRow({
  item,
  picked,
  onToggle,
  verbosePath,
}: {
  item: HealthIssue;
  picked: boolean;
  onToggle(): void;
  /** 重复曲目/缺失文件等需要看清"到底是哪个文件"的维度，
   *  多显示一行完整路径 + 大小 + 时长。 */
  verbosePath?: boolean;
}) {
  return (
    <div
      onClick={onToggle}
      className={cn(
        "mb-0.5 flex cursor-pointer items-start gap-2 rounded-[9px] px-1.5 py-1.5 transition-colors",
        picked ? "bg-white/70" : "hover:bg-white/40"
      )}
    >
      <input
        type="checkbox"
        checked={picked}
        onChange={onToggle}
        onClick={(e) => e.stopPropagation()}
        className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--accent)]"
      />
      <div className="min-w-0 flex-1" title={item.path}>
        <div className="flex min-w-0 items-center gap-1.5">
          <p className="min-w-0 truncate text-[12px] font-semibold text-ink">{item.title}</p>
          {item.online && (
            <span className="flex shrink-0 items-center gap-0.5 rounded-full bg-accent/12 px-1.5 py-[1px] text-[8.5px] font-semibold leading-none text-accent-deep">
              在线
            </span>
          )}
        </div>
        <p className="truncate text-[10px] text-ink-3">{item.artist || "未知歌手"}</p>
        {verbosePath && (
          <>
            {/* 完整路径：重复曲目必须看到它在哪个文件夹，
                否则根本无法判断该留哪一个 */}
            <p className="mt-0.5 break-all text-[9.5px] leading-snug text-ink-3/85">
              {item.path}
            </p>
            <p className="mt-0.5 flex items-center gap-2 text-[9.5px] font-semibold tabular-nums text-ink-3">
              <span>{fmtSize(item.size)}</span>
              <span className="text-ink-3/40">·</span>
              <span>{fmtDur(item.duration)}</span>
            </p>
          </>
        )}
      </div>
      <span
        className="w-[140px] shrink-0 truncate text-[10.5px] text-[#8a6412]"
        title={item.detail}
      >
        {item.detail}
      </span>
    </div>
  );
}
