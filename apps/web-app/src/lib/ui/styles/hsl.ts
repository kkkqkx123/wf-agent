/**
 * Shared HSL-channel helpers. Design tokens store colors as raw
 * "H S% L%" channel strings, while canvas-like renderers (Monaco,
 * xterm) need concrete hex strings. Tokens are parsed from the live
 * root styles and converted here so both bridges stay consistent.
 */

export interface Hsl {
	h: number;
	s: number;
	l: number;
}

const CHANNELS = /^(\d+(?:\.\d+)?)\s+(\d+(?:\.\d+)?)%\s+(\d+(?:\.\d+)?)%$/;

/** Parse a token's raw channel string; returns the fallback when absent. */
export function readHsl(styles: CSSStyleDeclaration, token: string, fallback: Hsl): Hsl {
	const raw = styles.getPropertyValue(`--${token}`).trim();
	const match = CHANNELS.exec(raw);
	if (!match) return fallback;
	return { h: Number(match[1]), s: Number(match[2]), l: Number(match[3]) };
}

/** Convert HSL channels to a hex string; alpha appends two extra digits. */
export function hslToHex({ h, s, l }: Hsl, alpha?: number): string {
	const sat = s / 100;
	const light = l / 100;
	const chroma = (1 - Math.abs(2 * light - 1)) * sat;
	const hue = (((h % 360) + 360) % 360) / 60;
	const second = chroma * (1 - Math.abs((hue % 2) - 1));
	let red = 0;
	let green = 0;
	let blue = 0;
	if (hue < 1) {
		red = chroma;
		green = second;
	} else if (hue < 2) {
		red = second;
		green = chroma;
	} else if (hue < 3) {
		green = chroma;
		blue = second;
	} else if (hue < 4) {
		green = second;
		blue = chroma;
	} else if (hue < 5) {
		red = second;
		blue = chroma;
	} else {
		red = chroma;
		blue = second;
	}
	const offset = light - chroma / 2;
	const byte = (value: number): string =>
		Math.round((value + offset) * 255)
			.toString(16)
			.padStart(2, '0');
	const rgb = `${byte(red)}${byte(green)}${byte(blue)}`.toUpperCase();
	if (alpha === undefined) return rgb;
	const alphaByte = Math.round(Math.min(1, Math.max(0, alpha)) * 255)
		.toString(16)
		.padStart(2, '0');
	return `${rgb}${alphaByte.toUpperCase()}`;
}
