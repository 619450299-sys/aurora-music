import appIcon from "@/assets/app-icon.png";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useApp } from "@/store/app";
import { usePlayer } from "@/store/player";
import { useSettings } from "@/store/settings";
import { api } from "@/lib/api";

export function TitleBar() {
  const songCount = useApp((s) => s.songs.length);
  const playlistCount = useApp((s) => s.playlists.length);
  const playing = usePlayer((s) => s.playing);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    void win.isMaximized().then(setMaximized).catch(() => {});
    void win
      .onResized(() => {
        void win.isMaximized().then(setMaximized).catch(() => {});
      })
      .then((fn) => {
        unlisten = fn;
      });
    return () => unlisten?.();
  }, []);

  const win = () => getCurrentWindow();

  return (
    <header
      data-tauri-drag-region
      className="relative z-30 flex h-[46px] shrink-0 items-center gap-3 px-3"
    >
      <div data-tauri-drag-region className="flex flex-1 items-center gap-2.5 pl-1">
        {/* 用真实的 App 图标，不要用渐变方块画占位 —— 那和桌面快捷方式上的
            图标对不上，用户会以为是两个软件。 */}
        <img
          data-tauri-drag-region
          src={appIcon}
          alt=""
          draggable={false}
          className="h-[26px] w-[26px] shrink-0 rounded-[7px] object-contain"
        />
        <div data-tauri-drag-region className="leading-none">
          <p data-tauri-drag-region className="text-[13px] font-semibold tracking-tight text-ink">
            Aurora Music
          </p>
          <p data-tauri-drag-region className="mt-[3px] text-[9.5px] font-medium tracking-[0.06em] text-ink-3">
            LOCAL PLAYER · TAURI
          </p>
        </div>
      </div>

      <div
        data-tauri-drag-region
        className="pointer-events-none absolute left-1/2 flex -translate-x-1/2 items-center gap-2"
      >
        <span className="pill h-7 gap-1.5 px-3">
          <span className={`h-1.5 w-1.5 rounded-full ${playing ? "bg-[#11A67F]" : "bg-[var(--ink-3)]"}`} />
          {songCount} 首歌曲 · {playlistCount} 个歌单
        </span>
      </div>

      <div className="flex items-center gap-1">
        <button className="titlebar-btn" onClick={() => void win().minimize()} title="最小化">
          <Minus size={14} strokeWidth={2.2} />
        </button>
        <button
          className="titlebar-btn"
          onClick={() => void win().toggleMaximize()}
          title={maximized ? "还原" : "最大化"}
        >
          <Square size={11.5} strokeWidth={2.4} />
        </button>
        <button
          className="titlebar-btn hover:!bg-[#F0435C] hover:!text-white"
          onClick={() => {
            // 🔴 必须调 quit 命令，不能只 `win().close()`。
            // `close()` 只销毁主窗口，而桌面歌词窗口（`visible:false`）
            // 从启动就存在、这时还活着 → Tauri 认为"还有窗口"就不退出
            // 事件循环 → 界面没了、歌还在放、进程留在任务管理器里。
            // 后端 `quit_app` 会停音频引擎、收掉歌词窗口、结束进程。
            void (async () => {
              // 先把防抖中的设置写盘（音量、窗口尺寸可能刚改过），
              // 进程一退就再没机会补写。
              try {
                await useSettings.getState().flush();
              } catch {
                /* 写盘失败也要能退出 */
              }
              try {
                await api.quit();
              } catch {
                // 老后端没有这条命令时退回关窗，至少别卡住
                await win().close();
              }
            })();
          }}
          title="关闭"
        >
          <X size={14} strokeWidth={2.4} />
        </button>
      </div>
    </header>
  );
}
