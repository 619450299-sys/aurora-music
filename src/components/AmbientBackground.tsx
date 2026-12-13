/**
 * 背景氛围层：三个极慢漂移的模糊色团 + 冷白径向光。
 * 只用 CSS 动画（合成层），不参与 React 重渲染。
 */
export function AmbientBackground() {
  return (
    <div className="pointer-events-none absolute inset-0 -z-10 overflow-hidden">
      <div
        className="aurora-blob animate-drift"
        style={{
          width: 620,
          height: 620,
          left: -160,
          top: -220,
          background: "radial-gradient(circle, hsl(var(--hue-a) 90% 78% / 0.55), transparent 68%)",
        }}
      />
      <div
        className="aurora-blob animate-drift"
        style={{
          width: 560,
          height: 560,
          right: -180,
          top: 40,
          animationDelay: "-6s",
          background: "radial-gradient(circle, hsl(var(--hue-b) 88% 80% / 0.5), transparent 68%)",
        }}
      />
      <div
        className="aurora-blob animate-drift"
        style={{
          width: 720,
          height: 520,
          left: "32%",
          bottom: -260,
          animationDelay: "-11s",
          background: "radial-gradient(circle, hsl(var(--hue-a) 70% 88% / 0.55), transparent 70%)",
        }}
      />
      <div
        className="absolute inset-0"
        style={{
          background:
            "radial-gradient(120% 90% at 50% -10%, rgba(255,255,255,0.55), transparent 55%)",
        }}
      />
    </div>
  );
}
