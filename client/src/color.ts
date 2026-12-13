export const validColor = (value: unknown): value is string => typeof value === "string" && /^#[\da-f]{6}$/iu.test(value);

/** WCAG relative luminance of a #rrggbb color. */
function luminance(hex: string): number {
  const channel = (at: number) => {
    const c = parseInt(hex.slice(at, at + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5);
}
const DARK_INK = "#10151b", LIGHT_INK = "#ffffff";
/** The ink with the stronger contrast on the color (WCAG contrast ratio). */
export function inkFor(hex: string): string {
  const color = luminance(hex);
  const ratio = (ink: string) => { const l = luminance(ink); return (Math.max(l, color) + 0.05) / (Math.min(l, color) + 0.05); };
  return ratio(DARK_INK) >= ratio(LIGHT_INK) ? DARK_INK : LIGHT_INK;
}

/** Hue in degrees, saturation and value in [0, 1]. Keep hue across neutral colors. */
export interface HSV { h: number; s: number; v: number }

export function toHSV(hex: string, previousHue = 0): HSV {
  const [r, g, b] = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16) / 255);
  const max = Math.max(r, g, b), delta = max - Math.min(r, g, b);
  if (!delta) return { h: previousHue, s: 0, v: max };
  const sector = max === r ? (g - b) / delta : max === g ? 2 + (b - r) / delta : 4 + (r - g) / delta;
  return { h: (sector * 60 + 360) % 360, s: delta / max, v: max };
}

export function toHex({ h, s, v }: HSV): string {
  const channel = (n: number) => {
    const k = (n + h / 60) % 6;
    const c = v * (1 - s * Math.max(0, Math.min(k, 4 - k, 1)));
    return Math.round(c * 255).toString(16).padStart(2, "0");
  };
  return "#" + channel(5) + channel(3) + channel(1);
}
