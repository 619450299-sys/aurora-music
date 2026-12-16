import { create } from "zustand";
import { BAND_COUNT, EFFECT_MAP, engine, foldGains10, type EffectKey } from "@/lib/audio";
import { api } from "@/lib/api";
import { native } from "@/lib/native";
import type { LyricLine, Song } from "@/lib/types";
import { useSettings } from "./settings";
import { toast } from "./toast";
// 听歌成就（纯娱乐统计；独立模块，失败不影响播放）
import { notePause, noteSongStart, noteTick } from "./achievements";

export type PlayMode = "sequence" | "repeat_all" | "repeat_one" | "shuffle";

export const PLAY_MODE_META: Record<PlayMode, { label: string; hint: string }> = {
  sequence: { label: "顺序播放", hint: "播完最后一首自动停止" },
  repeat_all: { label: "列表循环", hint: "播完自动回到第一首" },
  repeat_one: { label: "单曲循环", hint: "始终重复当前曲目" },
  shuffle: { label: "随机播放", hint: "随机挑一首接着放" },
};

const lyricCache = new Map<string, LyricLine[]>();

interface PlayerState {
  queue: Song[];
  queueSourceId: string;
  index: number;
  playing: boolean;
  position: number;
  duration: number;
  volume: number;
  muted: boolean;
  mode: PlayMode;
  effect: EffectKey;
  gains: number[];
  lyrics: LyricLine[];
  lyricIndex: number;
  lyricPath: string;
  /** 当前歌词是否为纯文本（无时间轴）→ 歌词区静态展示 */
  lyricStatic: boolean;
  audioError: string | null;
  lyricsWindowOpen: boolean;
  /**
   * **真正在播的那首歌**的 id。队列/歌单可以随便换，这个值不动。
   *
   * 之前没有它：切歌单后 `index` 被重置成新歌单的第一首，
   * 界面（标题、封面、列表高亮）跟着变成那首，而引擎里放的根本没变 ——
   * "显示在播 A，耳朵听到 B"。
   */
  playingId: string;
  /** 在播曲目的完整对象。切到不含它的歌单后，queue 里已经没有它，
   *  只能靠这份快照继续显示歌名/封面/歌词。 */
  playingSong: Song | null;

  hydrate(settings: Record<string, unknown>): void;
  setQueue(songs: Song[], sourceId: string, preferredId?: string): void;
  /** 只准备好曲目（加载源与歌词），不自动播放 —— 用于启动恢复 */
  prepare(songId: string): Promise<void>;
  playIndex(i: number): Promise<void>;
  playSong(song: Song): Promise<void>;
  toggle(): void;
  stop(): void;
  next(auto?: boolean): void;
  prev(): void;
  seek(ms: number): void;
  setVolume(v: number): void;
  toggleMute(): void;
  cycleMode(): void;
  setMode(mode: PlayMode): void;
  setEffect(key: EffectKey): void;
  setGains(gains: number[]): void;
  attachLyrics(songId: string, path: string): Promise<void>;
  /** 给指定曲目载入指定歌词文件（不调后端，仅刷新界面状态）。
   *  用于"关联歌词"——后端已经保存过了，这里只负责让界面立刻显示。 */
  reloadLyricsFor(songId: string, path: string): Promise<void>;
  reloadLyrics(song: Song): Promise<void>;
  setLyricsWindowOpen(open: boolean): void;
  current(): Song | null;
}

let loadToken = 0;
/** 音量下发的 rAF 句柄：拖动时一帧只发一次 IPC */
let volumeRaf = 0;

export const usePlayer = create<PlayerState>((set, get) => ({
  queue: [],
  queueSourceId: "",
  index: -1,
  playing: false,
  position: 0,
  duration: 0,
  volume: 72,
  muted: false,
  mode: "sequence",
  effect: "standard",
  gains: new Array(BAND_COUNT).fill(0),
  lyrics: [],
  lyricIndex: -1,
  lyricPath: "",
  lyricStatic: false,
  audioError: null,
  lyricsWindowOpen: false,
  playingId: "",
  playingSong: null,

  hydrate(settings) {
    const volume = Number(settings.volume ?? 72);
    const mode = (settings.playMode as PlayMode) ?? "sequence";
    const effect = (settings.effect as EffectKey) ?? "standard";
    const rawGains = settings.eqGains as number[] | undefined;
    // 老版本存的可能是 10 段，foldGains10 会转成 6 段
    const gains =
      Array.isArray(rawGains) && rawGains.length > 0
        ? foldGains10(rawGains.map((g) => Number(g) || 0))
        : EFFECT_MAP[effect]?.gains.slice() ?? new Array(BAND_COUNT).fill(0);

    set({
      volume,
      mode,
      effect,
      gains,
      lyricsWindowOpen: Boolean(settings.lyricsWindowOpen ?? false),
    });
    engine.setVolume(volume);
    // 🔴 必须同时下发给 Rust：实际播放走 native 链路，只设 Web Audio
    // 等于没设。以前漏了这句，导致界面显示的音量和真实音量不一致
    // （界面 0 但引擎 100，或反过来），拖音量条也"慢半拍"。
    void native.setVolume(volume).catch((e) => console.error("[volume] 下发失败", e));
    engine.applyEffect(effect, effect === "standard" ? gains : undefined);

    // 🔴 必须把「音效 + 增益」下发到 Rust。
    //
    // 以前只有 setEffect() 会下发，启动时走的是 hydrate()，后端 `eq.enabled`
    // 一直是构造时的 false —— 界面显示「现场氛围」，声音也确实是处理过的（
    // 那是另一条链路），但比特完美判定读到 EQ=关闭，于是误报「EQ 旁路」。
    // 这里补一次，和后端保持一致。
    void native
      .setEq(effect !== "standard", gains)
      .catch((e) => console.error("[eq] 启动同步失败", e));
    void native
      .setDynamics(
        effect === "standard" ? {} : ((EFFECT_MAP[effect]?.stages ?? {}) as Record<string, unknown>)
      )
      .catch((e) => console.error("[dynamics] 启动同步失败", e));
  },

  setQueue(songs, sourceId, preferredId) {
    const state = get();
    let index = -1;
    // 优先认「播放器实际在播的那首」，其次是调用方给的偏好
    const anchorId = state.playingId || (state.current()?.id ?? "");
    if (anchorId) index = songs.findIndex((s) => s.id === anchorId);
    if (index < 0 && preferredId) {
      index = songs.findIndex((s) => s.id === preferredId);
    }
    if (index < 0 && state.queueSourceId === sourceId) {
      const cur = state.current();
      if (cur) index = songs.findIndex((s) => s.id === cur.id);
    }
    // 关键：**在播的那首歌不在新歌单里时，不要自动选中第一首**。
    // 选中第一首会让界面显示"在播 X"，而引擎还在放原来那首；
    // index = -1 表示"这个歌单里没有正在播放的曲目"，列表不高亮任何一项，
    // 头部的歌名/封面/歌词继续跟真正在播的那首走。
    set({ queue: songs, queueSourceId: sourceId, index });
  },

  async prepare(songId) {
    const { queue } = get();
    const i = queue.findIndex((s) => s.id === songId);
    if (i < 0) return;
    const song = queue[i];
    set({ index: i, position: 0, duration: song.duration || 0, lyrics: [], lyricIndex: -1 });
    engine.setKnownDuration(song.duration || 0);
    // 注意：这里**不碰引擎**。prepare 只表示选中了这首歌，
    // 引擎的启动/装载统一由 playIndex 负责 —— 否则会在引擎未启动时
    // 投递 Load 命令而静默失败（表现为首次点播放毫无反应）。
    set({ playingSong: song });
    void get().reloadLyrics(song);
  },

  async playIndex(i) {
    const { queue } = get();
    const song = queue[i];
    if (!song) return;

    const token = ++loadToken;

    // 切歌窗口内屏蔽「上一首末尾残留 pos」写进进度条：
    // 切歌命令是异步投递的，load 生效前 nativePosition 可能仍返回旧曲末尾，
    // 不挡就会被写进 store → 进度条满格、歌词回到开头（实测截图）。
    suppressTailUntil = performance.now() + 1500;

    set({
      index: i,
      playingId: song.id,
      playingSong: song,
      position: 0,
      duration: song.duration || 0,
      lyricIndex: -1,
      lyrics: [],
      lyricPath: "",
      lyricStatic: false,
      audioError: null,
      playing: true,
    });
    engine.setKnownDuration(song.duration || 0);
    noteSongStart(song.id);

    try {
      const settings = useSettings.getState().values;
      const matchRate = Boolean(settings.matchSourceRate);
      // 开了"跟随"才去查采样率：这决定要不要为这首歌重开设备。
      // 不查的话 sourceRate 恒为 undefined，pick_output_rate 永远返回 48k，
      // "跟随采样率"这个开关就成了摆设。
      let sourceRate: number | undefined;
      if (matchRate) {
        sourceRate =
          (await native.probeRate(song.filepath).catch(() => null)) ?? undefined;
      }
      const opts = {
        device: (settings.outputDevice as string) || null,
        matchSourceRate: matchRate,
        sourceRate,
        // 每次 start 都带上开关状态，避免后端内存标志被重置后失效
        exclusive: Boolean(settings.exclusiveOutput),
        // 切歌：重建后不要恢复上一首的末尾位置（真凶：新歌唱一两句就被切）
        resume: false,
      };
      // 顺序很关键：**先 start（按这首歌的采样率开流），再装载**。
      //
      // 后端 `native_play_file` 装载前会读这首歌的真实采样率；若独占已生效
      // 且与当前输出不一致，它会先把独占流重建到新采样率，再装载。
      //
      // 所以这里只需要两步：
      //   1. start —— 冷启动时建立输出流（采样率未知时用 48k 兜底）
      //   2. playFile —— 内部按真实采样率决定是否重建 + 装载起播
      const st = await native.start(opts);
      if (!st.running) {
        // 引擎报告没起来：再试一次（常见于上一次 stop_all 之后）
        await native.start(opts);
      }
      await native.playFile(song.filepath);
    } catch (e) {
      // 失败必须把 playing 复原，否则界面显示"在播"但引擎没跑，
      // 进度条不动、拖动也没反应（因为分母或状态都不对）。
      // 🔴 引擎重建中的软失败（"请再点一次播放"）不弹 audioError 红条 ——
      //    那是瞬时状态，不是用户操作错误，复原 playing 让用户再点一次即可。
      const msg = String(e);
      const softRetry = msg.includes("请再点一次播放");
      usePlayer.setState({
        audioError: softRetry ? null : `无法打开音频：${e}`,
        playing: false,
      });
      void native.log(`playIndex 失败: ${e}`);
      return;
    }
    if (token !== loadToken) return;

    // 库里存的 duration 可能是 0（导入时没探测到）。补一次真实时长，
    // 否则进度条的分母是 0 —— 拖了就「弹回原位」。
    if (!song.duration) {
      const real = await native.durationOf(song.filepath).catch(() => null);
      if (real && real > 0 && token === loadToken) {
        usePlayer.setState({ duration: real });
      }
    }
    // 在线歌：再次播放时补拉缺失的封面/歌词（只对在线歌；本地歌直接 reloadLyrics）
    if (song.online) {
      void (async () => {
        try {
          const r = await api.onlineRepair(song.id);
          if (token !== loadToken) return;
          if (r?.cover) {
            const { invalidateLocalCover } = await import("@/lib/cover");
            invalidateLocalCover(song.filepath);
          }
          if (r?.lyric) await get().reloadLyrics(song);
          else if (!song.lrcPath) void get().reloadLyrics(song);
        } catch {
          void get().reloadLyrics(song);
        }
      })();
    } else {
      void get().reloadLyrics(song);
    }
  },

  async playSong(song) {
    const idx = get().queue.findIndex((s) => s.id === song.id);
    if (idx >= 0) return get().playIndex(idx);
    set({ queue: [...get().queue, song] });
    return get().playIndex(get().queue.length - 1);
  },

  toggle() {
    const { playing, index, queue } = get();
    if (index < 0 || queue.length === 0) {
      void get().playIndex(0);
      return;
    }
    if (playing) {
      notePause();
      void native.pause();
      set({ playing: false });
      return;
    }
    // 引擎还没起来（冷启动时 prepare 只设了 index，没开引擎）：
    // 这时 `native.play()` 会投给一个不存在的解码线程并被静默丢弃，
    // 表现就是"点了播放毫无反应"。必须走完整的 playIndex 走启动流程。
    if (!native.isRunning()) {
      void get().playIndex(index);
      return;
    }
    void native.play();
    set({ playing: true });
  },

  stop() {
    // 曲目被移除 / 显式停止：在播快照与 id 一起清掉，否则 current() 会继续返回它
    notePause();
    set({ playingId: "", playingSong: null });
    void native.pause();
    set({
      playing: false,
      position: 0,
      index: -1,
      lyrics: [],
      lyricIndex: -1,
      lyricPath: "",
    });
  },

  next(auto = false) {    const { queue, index, mode } = get();
    if (queue.length === 0) return;

    if (auto && mode === "repeat_one") {
      void native.seek(0);
      void native.play();
      return;
    }
    if (mode === "shuffle") {
      if (queue.length === 1) {
        void get().playIndex(0);
        return;
      }
      let i = index;
      while (i === index) i = Math.floor(Math.random() * queue.length);
      void get().playIndex(i);
      return;
    }
    const nextIdx = index + 1;
    if (nextIdx >= queue.length) {
      if (mode === "repeat_all") {
        void get().playIndex(0);
      } else {
        void native.pause();
        set({ playing: false, position: 0, index: -1, lyrics: [], lyricIndex: -1 });
      }
      return;
    }
    void get().playIndex(nextIdx);
  },

  prev() {
    const { queue, index, mode } = get();
    if (queue.length === 0) return;
    if (get().position > 3000) {
      void native.seek(0);
      set({ position: 0 });
      return;
    }
    let i = index - 1;
    if (i < 0) i = mode === "repeat_all" || mode === "shuffle" ? queue.length - 1 : 0;
    void get().playIndex(i);
  },

  seek(ms) {
    // 用户主动拖动 = 他的位置优先，立刻解除切歌窗口的残留屏蔽
    suppressTailUntil = 0;
    // 必须把 invoke 的失败暴露出来：以前是 void，错误被吞进虚空，
    // 表现成"拖了没反应"却看不到任何线索。
    native.seek(ms).then(
      () => void native.log(`store.seek 完成 ${ms}ms`),
      (e) => void native.log(`store.seek 失败 ${ms}ms: ${e}`)
    );
    set({ position: ms, lyricIndex: -1 });
  },

  setVolume(v) {
    const volume = Math.max(0, Math.min(100, Math.round(v)));
    // 界面立刻跟手（本地 state 先更新）
    set({ volume, muted: false });
    useSettings.getState().set("volume", volume);
    // 引擎侧合并发送：拖动一次会产生几十个 input 事件，
    // 每个都发 IPC 虽然已无锁，但仍会堆积。（一帧内只发最后一次）
    if (volumeRaf) cancelAnimationFrame(volumeRaf);
    volumeRaf = requestAnimationFrame(() => {
      volumeRaf = 0;
      const cur = get().volume;
      void native.setVolume(get().muted ? 0 : cur).catch((e) =>
        console.error("[volume] 下发失败", e)
      );
    });
  },

  toggleMute() {
    const muted = !get().muted;
    // 原生路径没有单独静音开关，用音量 0 表示。
    // 静音要立即生效，不走 rAF 合并（延迟一帧没必要）。
    void native.setVolume(muted ? 0 : get().volume).catch((e) =>
      console.error("[volume] 静音下发失败", e)
    );
    set({ muted });
  },

  cycleMode() {
    const order: PlayMode[] = ["sequence", "repeat_all", "repeat_one", "shuffle"];
    const i = order.indexOf(get().mode);
    get().setMode(order[(i + 1) % order.length]);
  },

  setMode(mode) {
    set({ mode });
    useSettings.getState().set("playMode", mode);
  },

  setEffect(key) {
    const spec = EFFECT_MAP[key] ?? EFFECT_MAP.standard;
    // 「标准」= 完全旁路（不是增益全 0），这是比特完美判定的第 ④ 条
    void native.setEq(key !== "standard", spec.gains);
    // 动态处理链：所有预设都下发，让后端按 stages 决定开关
    void native.setDynamics(
      key === "standard" ? {} : (spec.stages as Record<string, unknown>)
    );
    set({ effect: key, gains: spec.gains.slice() });
    useSettings.getState().set("effect", key);
    useSettings.getState().set("eqGains", spec.gains.slice());
  },

  setGains(gains) {
    void native.setEq(get().effect !== "standard", gains);
    set({ gains: gains.slice() });
    useSettings.getState().set("eqGains", gains.slice());
  },

  async attachLyrics(songId, path) {
    // 保存到后端
    await api.attachLyric(songId, path);
    // 刷新界面
    await get().reloadLyricsFor(songId, path);
  },

  /**
   * 给指定曲目载入指定歌词文件，只更新界面状态。
   *
   * 🔴 关键：**不依赖 `current()`**。
   *    原来的实现是 `const song = get().current()` 然后判断 `song.id === songId`。
   *    但 `current()` 的优先级是 `playingId` → `playingSong`，
   *    如果队列刚被 `setQueue` 换过、或这首不在当前歌单里，拿到的可能是
   *    另一个对象/返回 null，于是**静默跳过**，界面停在旧歌词上 ——
   *    正是用户看到的"关联了但不生效"。
   *
   *    现在按 id 在 queue 里查；查不到才回退 current()。
   */
  async reloadLyricsFor(songId, path) {
    // 清缓存：用户可能换了一个同名文件，缓存会读到旧内容
    lyricCache.delete(path);

    const st = get();
    const song =
      st.queue.find((s) => s.id === songId) ??
      (st.playingSong?.id === songId ? st.playingSong : null) ??
      (st.current()?.id === songId ? st.current() : null);

    if (!song) {
      if (import.meta.env.DEV) console.warn("[lyrics] 找不到曲目", songId);
      return;
    }

    // 只有"这首就是当前显示的那首"才刷新界面，
    // 否则会把正在播的另一首歌的歌词顶掉。
    const curId = st.current()?.id ?? "";
    const isShowing = curId === songId || (!curId && st.playingId === songId);

    if (import.meta.env.DEV) {
      console.log("[lyrics] reloadLyricsFor", { songId, path, curId, isShowing });
    }
    if (!isShowing) return;

    // 直接走读取，不做 `if (!path) findLyric` 的兜底 —— 路径是确定给的
    if (!path) {
      set({ lyrics: [], lyricIndex: -1, lyricPath: "", lyricStatic: false });
      return;
    }
    try {
      const parsed = await api.readLyrics(path);
      lyricCache.set(path, parsed.lines);
      set({ lyrics: parsed.lines, lyricIndex: -1, lyricPath: path, lyricStatic: Boolean(parsed.staticText) });
    } catch (e) {
      if (import.meta.env.DEV) console.error("[lyrics] 读取失败", path, e);
      set({ lyrics: [], lyricIndex: -1, lyricPath: "", lyricStatic: false });
    }
  },

  async reloadLyrics(song) {
    // 自定义音源 local 源 · lyric 动作（优先于本地 .lrc；未启用/未声明/失败静默回落）
    try {
      const fromSrc = await api.sourcesLocalLyric(song.title || "", song.artist || "", song.album || "", song.filepath).catch(() => null);
      if (fromSrc && fromSrc.lines.length > 0 && get().current()?.id === song.id) {
        set({ lyrics: fromSrc.lines, lyricIndex: -1, lyricPath: `lx:${song.filepath}`, lyricStatic: false });
        return;
      }
    } catch {
      // 日志在 Rust 侧已记；这里不打扰用户
    }
    let path = song.lrcPath;
    if (!path) {
      path = (await api.findLyric(song.filepath).catch(() => null)) ?? "";
    }
    if (!path) {
      set({ lyrics: [], lyricIndex: -1, lyricPath: "", lyricStatic: false });
      return;
    }
    const cached = lyricCache.get(path);
    if (cached) {
      set({ lyrics: cached, lyricIndex: -1, lyricPath: path, lyricStatic: false });
      return;
    }
    try {
      const parsed = await api.readLyrics(path);
      lyricCache.set(path, parsed.lines);
      set({ lyrics: parsed.lines, lyricIndex: -1, lyricPath: path, lyricStatic: Boolean(parsed.staticText) });
    } catch {
      set({ lyrics: [], lyricIndex: -1, lyricPath: "", lyricStatic: false });
    }
  },

  setLyricsWindowOpen(open) {
    set({ lyricsWindowOpen: open });
    useSettings.getState().set("lyricsWindowOpen", open);
  },

  current() {
    const { queue, index, playingId, playingSong } = get();
    // 在播曲目优先：队列里能查到就用队列里的（元数据更新过），
    // 查不到（切到了不含它的歌单）就用装载时留的快照。
    if (playingId) {
      const hit = queue.find((s) => s.id === playingId);
      if (hit) return hit;
      if (playingSong && playingSong.id === playingId) return playingSong;
      // 两样都没有就只能靠 index 兜底
    }
    return index >= 0 && index < queue.length ? queue[index] : null;
  },
}));

// ---------------------------------------------------------------- 引擎事件

let lastUiTick = 0;
let lastStateSync = 0;
let endedPending = false;
// 切歌后短暂屏蔽「上一首末尾残留 pos」写进进度条。
// 用纯时间戳，不用「等看到 pos≤250 才解锁」的闸门 —— 那个会被自己挡死。
let suppressTailUntil = 0;

// 原生引擎每 100ms 上报一次真实位置。这里只做「把状态写进 store」，
// 不再有 Web Audio 那套 bypassGraph 兜底 —— 出声路径在 Rust 里。
native.onTick((pos, dur, playing, ended) => {
  const state = usePlayer.getState();
  const now = performance.now();

  // ---- 听歌成就：真实播放时长累计（A 方案）----
  // 只认真实播放：引擎在播、且不在切歌/拖进度条的屏蔽窗口里；
  // 暂停/切歌/拖动期间调 notePause 重置采样时钟，不把停顿算进时长。
  const achievePlaying =
    playing && !ended && !(now < suppressTailUntil && dur > 0 && pos >= dur - 80);
  if (achievePlaying) noteTick(true, state.playingId || state.current()?.id || "");
  else notePause();

  // 播放状态以引擎为准，节流 200ms 避免每帧 setState。
  // **但播完那一刻例外**：引擎到 EOF 会瞬时置 playing=false，
  // 若照抄就会把"单曲循环刚要重新起播"的状态覆盖回暂停，
  // 于是循环永远起不来。ended 由后端消费式给出，优先于 playing。
  if (state.playing !== playing && now - lastStateSync > 200 && !ended) {
    lastStateSync = now;
    usePlayer.setState({ playing });
  }

  // 播到结尾 → 自动切歌。唯一权威判据是后端的 `ended`
  // （解码 EOF **且** ring 已播空）。
  //
  // 🔴 不再用「pos >= dur-80」位置兜底：后端位置现在是读时现算（G1），
  // 尾音播完才报 ended（G2）。旧的位置兜底会在切歌窗口被上一首的末尾
  // 位置误触发，表现就是「新歌唱一两句就跳走」。
  if (ended && !endedPending) {
    endedPending = true;
    void native.log(
      `[ended] 切歌 idx=${usePlayer.getState().index} pos=${pos} dur=${dur}`
    );
    window.setTimeout(() => {
      endedPending = false;
      handleEnded();
    }, 120);
  }

  if (now - lastUiTick < 90) return;
  lastUiTick = now;

  // 切歌后 1.5s 内，若 pos 贴着 dur（上一首末尾残留），不要写进进度条。
  // 纯时间屏蔽，不依赖任何「等看到 0」的状态机 —— 那个会自我锁死。
  if (now < suppressTailUntil && dur > 0 && pos >= dur - 80) {
    return;
  }

  let lyricIndex = state.lyricIndex;
  const lyrics = state.lyrics;
  if (lyrics.length) {
    let lo = 0;
    let hi = lyrics.length - 1;
    let found = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (lyrics[mid].timeMs <= pos + 40) {
        found = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    lyricIndex = found;
  }
  if (
    Math.abs(pos - state.position) > 60 ||
    lyricIndex !== state.lyricIndex ||
    (dur > 0 && Math.abs(dur - state.duration) > 200)
  ) {
    usePlayer.setState({
      position: pos,
      duration: dur > 0 ? dur : state.duration,
      lyricIndex,
    });
  }
});

function handleEnded() {
  const { index, queue, mode } = usePlayer.getState();
  if (mode === "repeat_one") {
    // 单曲循环：seek(0) 会把后端的 drained/ended 清掉并重新起播，
    // 但前端状态必须同步置回"在播"—— 否则轮询下一拍又把
    // playing 按引擎的瞬时 false 覆盖回来，界面就停在"已暂停"，
    // 用户看到的就是"播完卡住不放了"。
    usePlayer.setState({ playing: true, position: 0 });
    endedPending = true; // 下一拍再解锁，避免同一瞬间重复触发
    window.setTimeout(() => {
      endedPending = false;
    }, 400);
    // 单曲循环重播 = 这首歌又放了一遍 → 单曲次数 +1
    noteSongStart(usePlayer.getState().playingId);
    void native.seek(0);
    void native.play();
    return;
  }
  if (queue.length <= index + 1 && mode !== "repeat_all" && mode !== "shuffle") {
    notePause();
    usePlayer.setState({ playing: false, position: 0 });
    return;
  }
  usePlayer.getState().next(true);
}

// 引擎主动降级只做一次，用 info 提示，不重复轰炸
engine.onNotice((msg) => {
  const last = Number(useSettings.getState().values.lastNoticeAt ?? 0);
  if (Date.now() - last < 120_000) return;
  useSettings.getState().set("lastNoticeAt", Date.now());
  toast.info(msg);
});
