/** 预览用事件替身：打开歌词窗口预览时会回放一份示例数据 */
const DEMO_LINES = [
  "夜色漫过安静的窗",
  "风把路灯吹得摇晃",
  "我把耳机调到刚好",
  "听见城市慢慢睡着",
  "山路尽头还有微光",
  "像谁在远处轻轻唱",
  "把心事折成一封信",
  "寄往没有地址的远方",
  "你慢一点长大就好",
  "我慢一点变老就好",
].map((text, i) => ({ timeMs: 2000 + i * 4000, text }));

type Cb = (e: { payload: unknown }) => void;

export async function listen<T>(event: string, cb: (e: { payload: T }) => void) {
  const fn = cb as unknown as Cb;
  if (event === "lyric-lines") {
    window.setTimeout(
      () => fn({ payload: { lines: DEMO_LINES, title: "冈仁波齐", artist: "五年" } }),
      260
    );
  }
  if (event === "lyric-style") {
    // ?scheme=mist 之类可以直接预览某套配色（纯预览用，不进产品逻辑）
    const q = new URLSearchParams(window.location.search);
    window.setTimeout(
      () =>
        fn({
          payload: {
            accent: "aurora",
            scheme: q.get("scheme") ?? "aurora",
            fontSize: Number(q.get("font") ?? 32),
            opacity: Number(q.get("opacity") ?? 82),
          },
        }),
      200
    );
  }
  if (event === "lyric-tick") {
    window.setTimeout(
      () => fn({ payload: { position: 4000 + 4 * 4000 + 1800, index: 4, playing: true } }),
      700
    );
  }
  return () => {};
}

export async function once<T>(event: string, cb: (e: { payload: T }) => void) {
  return listen(event, cb);
}
export async function emit(_event: string, _payload?: unknown) {}
export async function emitTo(_target: string, _event: string, _payload?: unknown) {}
