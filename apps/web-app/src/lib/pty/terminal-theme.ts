import type { ITheme } from '@xterm/xterm';
import { applyTheme } from '#lib/stores/theme.svelte';
import { hslToHex, readHsl, type Hsl } from '#lib/ui/styles/hsl';

/**
 * Terminal theme derived from the live design tokens. xterm parses its own
 * color strings and cannot consume CSS variables, so the surface tokens and
 * the ANSI palette are read from the resolved root styles and converted to
 * hex before being handed to the Terminal options. Static fallbacks mirror
 * tokens.css so a non-browser build still yields a valid palette.
 */

const LIGHT: Record<string, Hsl> = {
	card: { h: 0, s: 0, l: 100 },
	'card-foreground': { h: 220, s: 20, l: 12 },
	'ansi-black': { h: 220, s: 20, l: 20 },
	'ansi-red': { h: 0, s: 70, l: 45 },
	'ansi-green': { h: 145, s: 60, l: 32 },
	'ansi-yellow': { h: 35, s: 85, l: 36 },
	'ansi-blue': { h: 215, s: 75, l: 45 },
	'ansi-magenta': { h: 290, s: 55, l: 48 },
	'ansi-cyan': { h: 190, s: 70, l: 33 },
	'ansi-white': { h: 220, s: 12, l: 52 },
	'ansi-bright-black': { h: 220, s: 12, l: 44 },
	'ansi-bright-red': { h: 0, s: 75, l: 55 },
	'ansi-bright-green': { h: 145, s: 55, l: 40 },
	'ansi-bright-yellow': { h: 35, s: 85, l: 46 },
	'ansi-bright-blue': { h: 215, s: 75, l: 58 },
	'ansi-bright-magenta': { h: 290, s: 55, l: 60 },
	'ansi-bright-cyan': { h: 190, s: 65, l: 43 },
	'ansi-bright-white': { h: 220, s: 15, l: 34 },
};

const DARK: Record<string, Hsl> = {
	card: { h: 220, s: 15, l: 12 },
	'card-foreground': { h: 210, s: 12, l: 90 },
	'ansi-black': { h: 220, s: 15, l: 38 },
	'ansi-red': { h: 0, s: 70, l: 66 },
	'ansi-green': { h: 145, s: 50, l: 58 },
	'ansi-yellow': { h: 40, s: 80, l: 66 },
	'ansi-blue': { h: 215, s: 70, l: 70 },
	'ansi-magenta': { h: 290, s: 55, l: 72 },
	'ansi-cyan': { h: 190, s: 60, l: 62 },
	'ansi-white': { h: 210, s: 12, l: 80 },
	'ansi-bright-black': { h: 215, s: 12, l: 55 },
	'ansi-bright-red': { h: 0, s: 80, l: 74 },
	'ansi-bright-green': { h: 145, s: 55, l: 68 },
	'ansi-bright-yellow': { h: 40, s: 85, l: 74 },
	'ansi-bright-blue': { h: 215, s: 75, l: 78 },
	'ansi-bright-magenta': { h: 290, s: 60, l: 80 },
	'ansi-bright-cyan': { h: 190, s: 65, l: 72 },
	'ansi-bright-white': { h: 210, s: 12, l: 92 },
};

const ANSI_NAMES = [
	'black',
	'red',
	'green',
	'yellow',
	'blue',
	'magenta',
	'cyan',
	'white',
] as const;

type AnsiName = (typeof ANSI_NAMES)[number];

/** xterm option key for one palette slot: ansi* / ansiBright*. */
function ansiKey(name: AnsiName, bright: boolean): string {
	return (bright ? 'ansiBright' : 'ansi') + name[0].toUpperCase() + name.slice(1);
}

function buildTheme(
	hex: (token: string) => string,
	tint: (token: string, alpha: number) => string,
): ITheme {
	const foreground = hex('card-foreground');
	const theme: Record<string, string> = {
		background: hex('card'),
		foreground,
		cursor: foreground,
		selectionBackground: tint('card-foreground', 0.2),
	};
	for (const name of ANSI_NAMES) {
		theme[ansiKey(name, false)] = hex(`ansi-${name}`);
		theme[ansiKey(name, true)] = hex(`ansi-bright-${name}`);
	}
	return theme as ITheme;
}

/**
 * Build the xterm theme for the given mode. Apply the theme to the root
 * element first so preset, accent and custom-theme changes are reflected,
 * matching how the Monaco bridge resolves its colors.
 */
export function syncTerminalTheme(theme: 'light' | 'dark'): ITheme {
	applyTheme(theme);
	const fallbacks = theme === 'dark' ? DARK : LIGHT;
	if (typeof document === 'undefined') {
		const staticHex = (token: string): string => `#${hslToHex(fallbacks[token])}`;
		const staticTint = (token: string, alpha: number): string =>
			`#${hslToHex(fallbacks[token], alpha)}`;
		return buildTheme(staticHex, staticTint);
	}
	const styles = getComputedStyle(document.documentElement);
	const missing = fallbacks['card-foreground'];
	const hex = (token: string): string =>
		`#${hslToHex(readHsl(styles, token, fallbacks[token] ?? missing))}`;
	const tint = (token: string, alpha: number): string =>
		`#${hslToHex(readHsl(styles, token, fallbacks[token] ?? missing), alpha)}`;
	return buildTheme(hex, tint);
}
