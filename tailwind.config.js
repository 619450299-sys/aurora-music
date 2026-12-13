/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./lyrics.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        canvas: "var(--canvas)",
        panel: "var(--panel)",
        ink: {
          DEFAULT: "var(--ink)",
          2: "var(--ink-2)",
          3: "var(--ink-3)",
        },
        accent: {
          DEFAULT: "var(--accent)",
          soft: "var(--accent-soft)",
          deep: "var(--accent-deep)",
          glow: "var(--accent-glow)",
        },
        line: "var(--line)",
        glass: "var(--glass)",
        "glass-strong": "var(--glass-strong)",
        "glass-line": "var(--glass-line)",
      },
      borderRadius: {
        card: "26px",
        panel: "34px",
        inner: "18px",
        ctl: "14px",
      },
      boxShadow: {
        float: "0 32px 70px -34px rgba(46,50,110,0.55), 0 4px 14px -8px rgba(46,50,110,0.28)",
        card: "0 18px 40px -26px rgba(46,50,110,0.45), inset 0 1px 0 rgba(255,255,255,0.72)",
        inner: "inset 0 1px 0 rgba(255,255,255,0.86), inset 0 -1px 0 rgba(120,126,190,0.10)",
        knob: "0 4px 10px -2px rgba(46,50,110,0.35)",
        accent: "0 14px 30px -14px var(--accent-glow)",
      },
      fontFamily: {
        sans: [
          "Inter",
          "-apple-system",
          "BlinkMacSystemFont",
          "Segoe UI Variable Display",
          "Segoe UI",
          "Microsoft YaHei UI",
          "PingFang SC",
          "sans-serif",
        ],
        num: ["SF Pro Display", "Inter", "Segoe UI", "sans-serif"],
      },
      letterSpacing: {
        tightest: "-0.045em",
      },
      transitionTimingFunction: {
        soft: "cubic-bezier(0.22, 1, 0.36, 1)",
        swift: "cubic-bezier(0.4, 0, 0.2, 1)",
      },
      keyframes: {
        breathe: {
          "0%,100%": { transform: "scale(1)", opacity: "0.85" },
          "50%": { transform: "scale(1.06)", opacity: "1" },
        },
        drift: {
          "0%": { transform: "translate3d(0,0,0) rotate(0deg)" },
          "50%": { transform: "translate3d(3%, -4%, 0) rotate(8deg)" },
          "100%": { transform: "translate3d(0,0,0) rotate(0deg)" },
        },
        shimmer: {
          "0%": { backgroundPosition: "0% 50%" },
          "100%": { backgroundPosition: "200% 50%" },
        },
        riseIn: {
          from: { opacity: "0", transform: "translateY(10px)" },
          to: { opacity: "1", transform: "translateY(0)" },
        },
      },
      animation: {
        breathe: "breathe 6s ease-in-out infinite",
        drift: "drift 18s ease-in-out infinite",
        shimmer: "shimmer 3s linear infinite",
        riseIn: "riseIn 0.5s cubic-bezier(0.22,1,0.36,1) both",
      },
    },
  },
  plugins: [],
};
