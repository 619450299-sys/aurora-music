/**
 * 启动页主题音（boot theme）
 * ---------------------------------------------------------------------------
 * 播放启动页的品牌音乐。音频来源有两层，**对用户完全无感**：
 *
 *   ① 自定义：用户在设置里导入的，存在 `%APPDATA%\...\boot-theme.<ext>`
 *   ② 内置：打包的 `public/boot-theme.mp3`（12.92 秒）
 *
 * 🔴 用户拍板（2026-12-12）：**两条路径没有区别**，都从头播。
 *    所以原先「内置音频从原音频 3.4s 起播」的特殊逻辑已删除 ——
 *    `currentTime` 一律从 0 开始。
 *
 * ## 行为约定（用户拍板，别改）
 *
 *   ① **不循环**。播完就停，之后静默。
 *   ② **自动模式切页时淡出**。`bootAutoEnter` 打开时 6.6s 离开幕布，
 *      用 0.7s 淡出（与 `.leaving` 的 0.7s 过渡同步）。
 *   ③ **手动模式播完就停**，不主动淡出。
 *   ④ **音量 0 起播**，设置读到后再抬 —— 见 App.tsx 的调用注释。
 *
 * ## 为什么用 <audio> 而不是 AudioBufferSource
 *
 * 启动页要尽早出声。`fetch + decodeAudioData` 至少几十到上百毫秒，
 * 其间 CSS 时间轴已经在跑，音画就错位了。`<audio>` 解析到文件头就开始播。
 *
 * 但**淡出**必须平滑：`audio.volume` 在 WebView2 上被量化成十几档，
 * 直接降有明显台阶感。所以淡出时把元素接进 Web Audio 的 GainNode，
 * 用 `linearRampToValueAtTime` 做真渐变。
 *
 * 🔴 与主播放引擎（`lib/audio.ts` 的 `engine`）**完全独立**：
 *    不共用 AudioContext，避免被用户的 EQ / 混响 / 限幅预设染色。
 */

import { api, mediaUrl } from "./api";

/** 内置音频。放 public/ 下，Vite 原样拷进 dist/，可用绝对路径引用 */
export const BUILTIN_BOOT_SRC = "/boot-theme.mp3";

/**
 * 解析该播哪个音频。
 *
 * 有自定义就转成 `media://` 协议地址（后端 `media_url`，支持 Range + CORS，
 * 和播放器主链路同一套，`<audio>` 能直接播任意本地路径）。
 * 没有就返回内置路径。
 *
 * 🔴 这里**必须容错**：查询失败（IPC 异常、后端未就绪）要回落到内置，
 *    而不是让整段开场音消失。开场音是锦上添花，不能因为一个查询失败就彻底静音。
 */
export async function resolveBootSoundSrc(): Promise<string> {
  try {
    const path = await api.bootSoundPath();
    if (path) {
      const url = await mediaUrl(path);
      if (url) return url;
    }
  } catch (e) {
    console.warn("[bootSound] 查询自定义音频失败，回落内置", e);
  }
  return BUILTIN_BOOT_SRC;
}

export interface BootSoundHandle {
  /** 平滑淡出并停止。duration 单位秒，默认 0.7（与幕布 leaving 的 0.7s 对齐） */
  stop: (duration?: number) => void;
  /** 立刻硬停（兜底/出错时用，正常路径不要用） */
  kill: () => void;
  /** 设置音量 0~1（用于"读到设置后再抬起来"） */
  setVolume: (v: number) => void;
  /**
   * 无缝换源。
   *
   * 用途：先用内置音频立刻起播（零延迟），后台查到用户有自定义的再换过去。
   * 🔴 换源后 `currentTime` 保持不变 —— 用户听不出中间换过文件。
   *    如果新文件比当前进度还短，就从头播（否则会卡在末尾）。
   */
  switchSrc: (src: string) => void;
  /**
   * 自然播完时回调（不含手动 stop / kill）。
   *
   * 用途：设置页的「试听」按钮要在音频**真的播完**时变回「试听」。
   *
   * 🔴 不能用「固定时长定时器」代替 —— 早期实现按 20 秒上限定时器复位，
   *    试听一首 3 秒的音频，按钮要多挂 17 秒才恢复，用户会以为还在播。
   *
   * 可多次注册；音频已结束才注册的话**不会**被调用（那时该看自己的状态）。
   */
  onEnded: (cb: () => void) => void;
}

/**
 * 播放主题音。
 *
 * @param src     已经解析好的音频地址（`/boot-theme.mp3` 或 `media://` 地址）
 * @param volume  初始音量 0~1，默认 1
 */
export function playBootSound(src: string, volume = 1): BootSoundHandle {
  const el = document.createElement("audio");
  el.src = src;
  el.preload = "auto";
  el.loop = false; // 🔴 用户明确要求不循环
  // 🔴 初始音量必须在 play() 之前设好。设成 0 时元素是"开播但无声"，
  //    拿到设置后再抬起来 —— 即使设置读盘要 300ms 也不会先漏一串声音。
  el.volume = Math.max(0, Math.min(1, volume));
  el.style.display = "none";
  (document.getElementById("boot") ?? document.body).appendChild(el);

  // ---- Web Audio 淡出链（按需创建） ----
  let ctx: AudioContext | null = null;
  let gain: GainNode | null = null;
  let source: MediaElementAudioSourceNode | null = null;
  let stopped = false;

  const cleanup = () => {
    try {
      el.pause();
      el.removeAttribute("src");
      el.load(); // 断掉解码器，释放内存
    } catch {
      /* 忽略 */
    }
    el.remove();
    try {
      source?.disconnect();
      gain?.disconnect();
    } catch {
      /* 忽略 */
    }
    void ctx?.close().catch(() => {});
    ctx = null;
    gain = null;
    source = null;
  };

  const setVolume = (v: number) => {
    const target = Math.max(0, Math.min(1, v));
    if (gain && ctx) {
      gain.gain.cancelScheduledValues(ctx.currentTime);
      gain.gain.setValueAtTime(target, ctx.currentTime);
    } else {
      try {
        el.volume = target;
      } catch {
        /* 忽略 */
      }
    }
  };

  /**
   * 平滑淡出。
   *
   * 🔴 为什么临时搭 Web Audio 图：`el.volume` 在 WebView2 上分档，
   *    直接降会"咔咔"跳档；GainNode + linearRamp 才是真平滑。
   *
   * 🔴 为什么失败必须回落到 el.volume：调用 `createMediaElementSource` 之后，
   *    元素的声音**只**走 Web Audio 图。若 AudioContext 被策略拦，
   *    声音会彻底消失 —— 比"淡出有台阶"糟糕得多。
   */
  const stop = (duration = 0.7) => {
    if (stopped) return;
    stopped = true;

    const fallbackFade = () => {
      const steps = 16;
      const stepMs = (duration * 1000) / steps;
      let i = 0;
      const timer = window.setInterval(() => {
        i++;
        try {
          el.volume = Math.max(0, 1 - i / steps);
        } catch {
          /* 忽略 */
        }
        if (i >= steps) {
          window.clearInterval(timer);
          cleanup();
        }
      }, stepMs);
    };

    try {
      const Ctor: typeof AudioContext | undefined =
        window.AudioContext ??
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (!Ctor) {
        fallbackFade();
        return;
      }
      ctx = new Ctor();
      if (ctx.state === "suspended") void ctx.resume().catch(() => {});

      gain = ctx.createGain();
      // 从**当前**音量开始降，因为可能还停在 0（设置未读到就被关掉）
      gain.gain.setValueAtTime(el.volume, ctx.currentTime);
      gain.gain.linearRampToValueAtTime(0.0001, ctx.currentTime + duration);

      source = ctx.createMediaElementSource(el);
      source.connect(gain);
      gain.connect(ctx.destination);

      window.setTimeout(cleanup, duration * 1000 + 80);
    } catch (e) {
      console.warn("[bootSound] Web Audio 淡出不可用，回落原生音量", e);
      fallbackFade();
    }
  };

  const kill = () => {
    if (stopped) return;
    stopped = true;
    cleanup();
  };

  /** 自然播完的订阅者。手动 stop/kill **不**触发（那是用户主动行为）。 */
  const endedCallbacks = new Set<() => void>();
  const onEnded = (cb: () => void) => {
    endedCallbacks.add(cb);
  };

  /**
   * 无缝换源。
   *
   * 🔴 关键点：换 `src` 会让元素重新加载、`currentTime` 归零。
   *    所以要记下切换瞬间的进度，`loadedmetadata` 后补回去。
   * 🔴 换源期间必须保持音量 —— `el.load()` 不会重置 volume，
   *    但如果此时还在"音量 0 等设置"的状态，也不该提前抬起来。
   */
  const switchSrc = (next: string) => {
    if (stopped || !next || next === el.src) return;
    const keepTime = el.currentTime;
    const wasPlaying = !el.paused && !el.ended;
    try {
      el.src = next;
      el.load();
      el.addEventListener(
        "loadedmetadata",
        () => {
          if (stopped) return;
          // 新文件可能比当前进度短：那就从头开始，不要卡在末尾
          const d = Number.isFinite(el.duration) ? el.duration : 0;
          try {
            el.currentTime = d > 0 && keepTime < d - 0.5 ? keepTime : 0;
          } catch {
            /* 忽略 */
          }
          if (wasPlaying) {
            void el.play().catch((e) => {
              console.warn("[bootSound] 换源后续播失败", e);
            });
          }
        },
        { once: true },
      );
    } catch (e) {
      console.warn("[bootSound] 换源失败，保持当前音频", e);
    }
  };

  // ---- 起播 ----
  try {
    // 🔴 不设 currentTime —— 内置和自定义都从头播（用户拍板）。
    void el.play().catch((e) => {
      // 最常见原因：WebView2 的自动播放策略。启动页不是用户手势触发，
      // 被拦是正常的 —— 只记日志，不弹提示（用户没做错什么）。
      console.warn("[bootSound] 自动播放被拦或解码失败，静默跳过", e);
    });

    el.addEventListener(
      "ended",
      () => {
        if (!stopped) {
          stopped = true;
          cleanup();
          // 通知订阅者（设置页的试听按钮据此复位）。
          // 先 cleanup 再回调：回调里可能会立刻再点一次播放，
          // 此时旧句柄必须已经释放干净，否则两路音频叠着响。
          endedCallbacks.forEach((cb) => {
            try {
              cb();
            } catch {
              /* 单个订阅者出错不影响其它 */
            }
          });
          endedCallbacks.clear();
        }
      },
      { once: true },
    );
  } catch (e) {
    console.warn("[bootSound] 播放失败", e);
  }

  return { stop, kill, setVolume, switchSrc, onEnded };
}
