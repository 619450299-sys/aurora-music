import { Download, ExternalLink, Sparkles, X } from "lucide-react";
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
 * 所以这里**只做三件事**：告诉有新版、列出改了什么、给个链接。
 * 装不装、什么时候装，用户自己决定。
 *
 * ## 为什么点「查看更新」是打开浏览器
 *
 * 用 `open_external` 交给系统浏览器：用户在浏览器里能看到完整的
 * Release 页面（截图、说明、历史版本），比内置一个下载器更透明，
 * 也不需要在应用内处理安装文件。
 */
export function UpdateNotice({
  data,
  onClose,
}: {
  data: UpdateCheck;
  onClose(): void;
}) {
  if (data.check !== "update") return null;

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

      {/* 底部：只给「打开浏览器」一条路，不做应用内下载 */}
      <div className="flex items-center gap-2 border-t border-white/50 px-4 py-3">
        <p className="min-w-0 flex-1 text-[9.5px] leading-relaxed text-ink-3">
          在浏览器中打开下载页，装不装由你决定。
        </p>
        <Button
          size="sm"
          variant="ghost"
          onClick={onClose}
        >
          稍后
        </Button>
        <Button
          size="sm"
          onClick={() => {
            // 用系统浏览器打开：应用内不处理安装包
            void api.openExternal(data.url).catch(() => {});
            onClose();
          }}
        >
          <ExternalLink size={12} /> 查看更新
        </Button>
      </div>
    </div>
  );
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
