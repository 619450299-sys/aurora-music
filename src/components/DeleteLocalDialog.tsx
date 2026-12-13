import { TriangleAlert } from "lucide-react";
import { useState } from "react";
import { api } from "@/lib/api";
import type { Song } from "@/lib/types";
import { useApp } from "@/store/app";
import { usePlayer } from "@/store/player";
import { toast } from "@/store/toast";
import { Button } from "./ui/Button";
import { Dialog } from "./ui/Dialog";

interface Props {
  /** 待删除的歌曲；空数组 = 关闭 */
  targets: Song[];
  onClose(): void;
}

/**
 * 删除本地文件的确认弹窗。
 *
 * 🔴 与「从音乐库删除」是两个动作：
 *    - 从音乐库删除 → 只是不再显示，文件还在
 *    - 删除本地文件 → 文件进回收站
 *
 * 放行判定在后端（`local_delete::precheck`），这里只负责确认。
 *
 * 结果**不再弹第二个面板**：删完直接关窗，结果走 toast。
 * 软提示（时长不符 / 不在导入目录 / 危险目录）拼进同一条 toast 的说明里。
 */
export function DeleteLocalDialog({ targets, onClose }: Props) {
  const open = targets.length > 0;
  const [busy, setBusy] = useState(false);

  const confirm = async () => {
    if (!targets.length) return;
    setBusy(true);
    try {
      const ids = targets.map((t) => t.id);
      const res = await api.deleteLocalFiles(ids);
      // 刷新音乐库；后端也会 emit library-changed，这里主动拉一次让列表立刻更新
      const snap = await api.snapshot();
      useApp.getState().applySnapshot(snap);
      // 删掉的是当前在播曲目的话，播放器要停
      const playingId = usePlayer.getState().current()?.id;
      if (playingId && ids.includes(playingId)) usePlayer.getState().stop();

      // 软提示合并成一句，附在成功提示后面（去重，避免同一句刷几遍）
      const notes = [
        ...new Set(
          res.items.flatMap((i) => i.warnings).filter((w) => !w.includes("已自动暂停"))
        ),
      ];
      const tail = notes.length > 0 ? `（${notes.join("；")}）` : "";

      if (res.trashed > 0) {
        toast.success(
          `${res.trashed} 个文件已移入回收站` +
            (res.skipped > 0 ? `，${res.skipped} 个未删除` : "") +
            tail
        );
      } else if (res.missing > 0) {
        toast.info(`${res.missing} 首文件已不存在，仅清理了音乐库记录`);
      } else if (res.skipped > 0) {
        const reason = res.items.find((i) => !i.ok)?.reason ?? "";
        toast.error(`未删除：${reason || "回收站操作失败"}`);
      }
      onClose();
    } catch (e) {
      toast.error(`删除失败：${e}`);
    } finally {
      setBusy(false);
    }
  };

  const single = targets.length === 1;

  return (
    <Dialog
      open={open}
      onClose={() => {
        if (busy) return;
        onClose();
      }}
      title="删除本地文件"
      description={`文件会被移入回收站（可还原），同时从音乐库移除。${
        single ? "" : ` 共 ${targets.length} 个文件。`
      }`}
      width={520}
      footer={
        <>
          <Button variant="ghost" size="sm" disabled={busy} onClick={onClose}>
            取消
          </Button>
          <Button variant="danger" size="sm" disabled={busy} onClick={() => void confirm()}>
            {busy ? "正在删除…" : single ? "移入回收站" : `全部移入回收站（${targets.length}）`}
          </Button>
        </>
      }
    >
      <div className="scroll-thin max-h-[300px] space-y-1 overflow-y-auto">
        {targets.map((s) => (
          <div key={s.id} className="rounded-[10px] bg-white/55 px-2.5 py-1.5">
            <p className="truncate text-[12px] font-semibold text-ink">
              {s.title}
              {s.artist && <span className="text-ink-3"> · {s.artist}</span>}
            </p>
            <p className="mt-0.5 truncate text-[10px] text-ink-3" title={s.filepath}>
              {s.filepath}
            </p>
          </div>
        ))}
      </div>

      <div className="mt-2 flex items-start gap-1.5 text-[10.5px] leading-relaxed text-ink-3">
        <TriangleAlert size={11} className="mt-[2px] shrink-0" />
        <span>
          正在播放的文件会先自动暂停；时长不符、不在导入目录等异常只作提示，不阻止删除。
        </span>
      </div>
    </Dialog>
  );
}
