export interface AccentTheme {
  key: string;
  name: string;
  accent: string;
  deep: string;
  soft: string;
  glow: string;
  hueA: number;
  hueB: number;
  /** 封面/极光渐变的三色 */
  art: [string, string, string];
}

export const ACCENTS: AccentTheme[] = [
  {
    key: "aurora",
    name: "梦幻紫",
    accent: "#6E5BF0",
    deep: "#4B3BC4",
    soft: "rgba(110,91,240,0.13)",
    glow: "rgba(110,91,240,0.55)",
    hueA: 250,
    hueB: 214,
    art: ["#B7A9FF", "#7C63F5", "#4B3BC4"],
  },
  {
    key: "ocean",
    name: "深海蓝",
    accent: "#2F6BF3",
    deep: "#1B45B8",
    soft: "rgba(47,107,243,0.13)",
    glow: "rgba(47,107,243,0.5)",
    hueA: 222,
    hueB: 196,
    art: ["#A9C4FF", "#4C7BF0", "#1B45B8"],
  },
  {
    key: "mint",
    name: "翡翠绿",
    accent: "#11A67F",
    deep: "#0A6E55",
    soft: "rgba(17,166,127,0.13)",
    glow: "rgba(17,166,127,0.5)",
    hueA: 163,
    hueB: 190,
    art: ["#A5EBD6", "#3EC7A0", "#0A6E55"],
  },
  {
    key: "sunset",
    name: "烈焰红",
    accent: "#F0435C",
    deep: "#B71F35",
    soft: "rgba(240,67,92,0.13)",
    glow: "rgba(240,67,92,0.5)",
    hueA: 350,
    hueB: 22,
    art: ["#FFB3BE", "#F4566B", "#B71F35"],
  },
  {
    key: "gold",
    name: "尊贵金",
    accent: "#C08A2E",
    deep: "#8E5F12",
    soft: "rgba(192,138,46,0.14)",
    glow: "rgba(192,138,46,0.5)",
    hueA: 38,
    hueB: 54,
    art: ["#F2DCA9", "#D8A845", "#8E5F12"],
  },
];

export const ACCENT_MAP = Object.fromEntries(ACCENTS.map((a) => [a.key, a]));

export function applyAccent(key: string) {
  const theme = ACCENT_MAP[key] ?? ACCENTS[0];
  const root = document.documentElement;
  root.style.setProperty("--accent", theme.accent);
  root.style.setProperty("--accent-deep", theme.deep);
  root.style.setProperty("--accent-soft", theme.soft);
  root.style.setProperty("--accent-glow", theme.glow);
  root.style.setProperty("--hue-a", String(theme.hueA));
  root.style.setProperty("--hue-b", String(theme.hueB));
  root.dataset.accent = theme.key;
  return theme;
}

export function accentTheme(key: string): AccentTheme {
  return ACCENT_MAP[key] ?? ACCENTS[0];
}
