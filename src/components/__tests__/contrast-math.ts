/**
 * WCAG contrast math for oklch() design tokens.
 *
 * Pipeline: oklch -> OKLab -> linear sRGB (Ottosson matrices) -> gamma-encoded sRGB
 * -> alpha-composite in gamma space (this is how browsers actually blend rgba/oklch-with-alpha
 * colors -- Porter-Duff "over" applied to the stored, encoded component values, not to
 * linear-light values; e.g. `rgba(0,0,0,.5)` over white renders as #808080, not the lighter
 * result you'd get from linear-light blending) -> WCAG relative luminance -> (L1+0.05)/(L2+0.05).
 *
 * Sanity check: oklch(1 0 0) must convert to pure (1,1,1) white.
 */

export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

export function oklchToLinearSrgb(L: number, C: number, Hdeg: number): [number, number, number] {
  const h = (Hdeg * Math.PI) / 180;
  const a = C * Math.cos(h);
  const b = C * Math.sin(h);

  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.291485548 * b;

  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;

  const r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const bl = -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s;
  return [r, g, bl];
}

export function linearToGamma(c: number): number {
  const cc = Math.min(1, Math.max(0, c));
  return cc <= 0.0031308 ? cc * 12.92 : 1.055 * Math.pow(cc, 1 / 2.4) - 0.055;
}

export function gammaToLinear(c: number): number {
  return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
}

/** Parses "oklch(L C H)" or "oklch(L C H / A%)" / "oklch(L C H / A)". */
export function parseOklch(str: string): { L: number; C: number; H: number; A: number } {
  const m = str
    .trim()
    .match(/^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*(?:\/\s*([\d.]+)(%)?\s*)?\)$/);
  if (!m) throw new Error(`Cannot parse oklch: ${str}`);
  const L = parseFloat(m[1]!);
  const C = parseFloat(m[2]!);
  const H = parseFloat(m[3]!);
  let A = 1;
  if (m[4] !== undefined) {
    A = m[5] === "%" ? parseFloat(m[4]) / 100 : parseFloat(m[4]);
  }
  return { L, C, H, A };
}

export function oklchStringToRgba(str: string): Rgba {
  const { L, C, H, A } = parseOklch(str);
  const [r, g, b] = oklchToLinearSrgb(L, C, H);
  return { r: linearToGamma(r), g: linearToGamma(g), b: linearToGamma(b), a: A };
}

export function withOpacity(rgba: Rgba, opacityFraction: number): Rgba {
  return { ...rgba, a: rgba.a * opacityFraction };
}

/** Alpha-composites `fg` (with alpha) over an opaque `bg`, in gamma sRGB space. */
export function compositeOver(fg: Rgba, bg: Rgba): Rgba {
  const a = fg.a;
  return {
    r: fg.r * a + bg.r * (1 - a),
    g: fg.g * a + bg.g * (1 - a),
    b: fg.b * a + bg.b * (1 - a),
    a: 1,
  };
}

export function relLuminance(rgbaGamma: Rgba): number {
  const r = gammaToLinear(rgbaGamma.r);
  const g = gammaToLinear(rgbaGamma.g);
  const b = gammaToLinear(rgbaGamma.b);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrastRatio(rgba1: Rgba, rgba2: Rgba): number {
  const L1 = relLuminance(rgba1);
  const L2 = relLuminance(rgba2);
  const lighter = Math.max(L1, L2);
  const darker = Math.min(L1, L2);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Ratio of an oklch() color (optionally with an extra opacity fraction, e.g. Tailwind's /65) against an opaque backdrop. */
export function ratio(fgOklch: string, backdropOklch: string, fgExtraOpacity = 1): number {
  const bg = oklchStringToRgba(backdropOklch);
  if (bg.a !== 1) throw new Error("backdrop must be opaque");
  let fg = oklchStringToRgba(fgOklch);
  fg = withOpacity(fg, fgExtraOpacity);
  const composited = fg.a < 1 ? compositeOver(fg, bg) : fg;
  return contrastRatio(composited, bg);
}

/** Ratio of opaque text sitting on a tinted layer (toneOklch at tintOpacity) which itself sits over an opaque surface. */
export function textOverTint(
  textOklch: string,
  toneOklch: string,
  tintOpacity: number,
  surfaceOklch: string,
): number {
  const surface = oklchStringToRgba(surfaceOklch);
  const tint = withOpacity(oklchStringToRgba(toneOklch), tintOpacity);
  const backdrop = compositeOver(tint, surface);
  const text = oklchStringToRgba(textOklch);
  return contrastRatio(text, backdrop);
}

/** Extracts `--name: value;` custom-property declarations from a single CSS selector block (e.g. the body of `:root { ... }`). */
export function parseCssCustomProperties(blockBody: string): Record<string, string> {
  const tokens: Record<string, string> = {};
  const re = /--([\w-]+):\s*([^;]+);/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(blockBody)) !== null) {
    tokens[m[1]!] = m[2]!.trim();
  }
  return tokens;
}

/** Extracts the body of the first top-level `selector { ... }` block matching `selectorRegex` in `css`. Assumes no nested braces inside the block (true for flat custom-property declarations). */
export function extractBlock(css: string, selectorRegex: RegExp): string {
  const m = selectorRegex.exec(css);
  if (!m) throw new Error(`Selector not found: ${selectorRegex}`);
  const start = m.index + m[0].length;
  const end = css.indexOf("}", start);
  if (end === -1) throw new Error("Unterminated block");
  return css.slice(start, end);
}
