import { emitTo, listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { usePlayer } from "@/store/player";
import { useSettings } from "@/store/settings";

/**
 * 主窗口 → 桌面歌词窗口的单向广播。
 * 歌词内容只在切歌时发一次；位置/高亮用 80ms 轻量 tick。
 * 歌词窗每次「醒来」（首次显示 / 从隐藏恢复 / 重新加载）都会发 lyrics-ready，
 * 这里立刻补发一份完整快照，避免它停在空白或旧内容。
 */
export function LyricBridge() {
  const lyrics = usePlayer((s) => s.lyrics);
  const song = usePlayer((s) => s.current());
  const songId = song?.id ?? "";

  const pushAll = () => {
    const p = usePlayer.getState();
    const cur = p.current();
    void emitTo("lyrics", "lyric-lines", {
      lines: p.lyrics,
      title: cur?.title ?? "",
      artist: cur?.artist ?? "",
      songId: cur?.id ?? "",
    }).catch(() => {});
    const st = useSettings.getState();
    void emitTo("lyrics", "lyric-style", {
      accent: st.values.accent ?? "aurora",
      scheme: st.values.lyricScheme ?? "lime",
      fontSize: st.values.lyricFontSize ?? 50,
      opacity: st.values.lyricOpacity ?? 70,
    }).catch(() => {});
  };

  useEffect(() => {
    const unsubs: Array<() => void> = [];
    void listen("lyrics-ready", () => {
      pushAll();
    }).then((fn) => unsubs.push(fn));
    return () => unsubs.forEach((fn) => fn());
  }, []);

  useEffect(() => {
    void emitTo("lyrics", "lyric-lines", {
      lines: lyrics,
      title: song?.title ?? "",
      artist: song?.artist ?? "",
      songId,
    }).catch(() => {});
  }, [lyrics, song?.title, song?.artist, songId]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      const p = usePlayer.getState();
      // 窗口隐藏时主进程会直接丢弃事件，但仍然逐帧序列化 —— 这里提前拦掉
      if (!p.lyricsWindowOpen) return;
      void emitTo("lyrics", "lyric-tick", {
        position: p.position,
        index: p.lyricIndex,
        playing: p.playing,
      }).catch(() => {});
    }, 80);
    return () => window.clearInterval(timer);
  }, []);

  const accent = useSettings((s) => s.values.accent);
  const scheme = useSettings((s) => s.values.lyricScheme);
  const font = useSettings((s) => s.values.lyricFontSize);
  const opacity = useSettings((s) => s.values.lyricOpacity);

  useEffect(() => {
    void emitTo("lyrics", "lyric-style", {
      accent: accent ?? "aurora",
      scheme: scheme ?? "aurora",
      fontSize: font ?? 30,
      opacity: opacity ?? 82,
    }).catch(() => {});
  }, [accent, scheme, font, opacity]);

  return null;
}

