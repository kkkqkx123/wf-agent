import { applyTheme } from '#lib/stores/theme.svelte';

/**
 * Editor theme derived from the live design tokens. Monaco uses flat hex
 * colors while the app stores colors as HSL channels, so the tokens are read
 * from the resolved root styles and converted before defining the theme.
 */

type Monaco = typeof import('monaco-editor');

export const IDE_THEME_NAME = 'wf-ide-workbench';

interface Hsl {
	h: number;
	s: number;
	l: number;
}

const CHANNELS = /^(\d+(?:\.\d+)?)\s+(\d+(?:\.\d+)?)%\s+(\d+(?:\.\d+)?)%$/;

const LIGHT: Record<string, Hsl> = {
	'code-keyword': { h: 265, s: 55, l: 48 },
	'code-string': { h: 145, s: 55, l: 34 },
	'code-comment': { h: 215, s: 12, l: 52 },
	'code-number': { h: 20, s: 78, l: 44 },
	'code-function': { h: 215, s: 75, l: 46 },
	'code-type': { h: 32, s: 82, l: 40 },
	foreground: { h: 220, s: 20, l: 12 },
	'card-foreground': { h: 220, s: 20, l: 12 },
	'muted-foreground': { h: 215, s: 12, l: 46 },
	card: { h: 0, s: 0, l: 100 },
	popover: { h: 0, s: 0, l: 100 },
	border: { h: 214, s: 16, l: 89 },
	brand: { h: 24, s: 88, l: 40 },
	ring: { h: 220, s: 20, l: 40 },
	'state-selected': { h: 24, s: 80, l: 94 },
	'state-selected-inactive': { h: 28, s: 20, l: 92 },
	'state-hover': { h: 214, s: 20, l: 94 },
	'scrollbar-thumb': { h: 215, s: 14, l: 72 },
	'diff-add': { h: 142, s: 71, l: 45 },
	'diff-change': { h: 38, s: 92, l: 50 },
	'diff-delete': { h: 0, s: 84, l: 60 },
};

const DARK: Record<string, Hsl> = {
	'code-keyword': { h: 265, s: 70, l: 76 },
	'code-string': { h: 145, s: 50, l: 66 },
	'code-comment': { h: 215, s: 12, l: 58 },
	'code-number': { h: 20, s: 80, l: 68 },
	'code-function': { h: 215, s: 72, l: 74 },
	'code-type': { h: 32, s: 82, l: 68 },
	foreground: { h: 210, s: 12, l: 90 },
	'card-foreground': { h: 210, s: 12, l: 90 },
	'muted-foreground': { h: 215, s: 12, l: 62 },
	card: { h: 220, s: 15, l: 12 },
	popover: { h: 220, s: 16, l: 13 },
	border: { h: 217, s: 13, l: 22 },
	brand: { h: 24, s: 90, l: 62 },
	ring: { h: 213, s: 18, l: 62 },
	'state-selected': { h: 24, s: 45, l: 19 },
	'state-selected-inactive': { h: 220, s: 10, l: 20 },
	'state-hover': { h: 217, s: 14, l: 18 },
	'scrollbar-thumb': { h: 217, s: 12, l: 32 },
	'diff-add': { h: 142, s: 58, l: 52 },
	'diff-change': { h: 38, s: 88, l: 58 },
	'diff-delete': { h: 0, s: 78, l: 64 },
};

function readHsl(styles: CSSStyleDeclaration, token: string, fallback: Hsl): Hsl {
	const raw = styles.getPropertyValue(`--${token}`).trim();
	const match = CHANNELS.exec(raw);
	if (!match) return fallback;
	return { h: Number(match[1]), s: Number(match[2]), l: Number(match[3]) };
}

function hslToHex({ h, s, l }: Hsl, alpha?: number): string {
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

/**
 * Resolve a single design token to the hex color Monaco expects for the given
 * theme, reading the live root styles so preset changes are reflected.
 */
export function resolvedTokenHex(theme: 'light' | 'dark', token: string): string {
	const fallbacks = theme === 'dark' ? DARK : LIGHT;
	const fallback = fallbacks[token] ?? fallbacks.foreground;
	if (typeof document === 'undefined') return `#${hslToHex(fallback)}`;
	const styles = getComputedStyle(document.documentElement);
	return `#${hslToHex(readHsl(styles, token, fallback))}`;
}

/**
 * Apply the theme to the root element first, then read the resolved tokens so
 * preset, accent and custom theme changes are reflected in the editor colors.
 */
export function syncIdeTheme(monaco: Monaco, theme: 'light' | 'dark'): string {
	if (typeof document === 'undefined') return IDE_THEME_NAME;
	applyTheme(theme);
	const styles = getComputedStyle(document.documentElement);
	const fallbacks = theme === 'dark' ? DARK : LIGHT;
	const hex = (token: string): string =>
		hslToHex(readHsl(styles, token, fallbacks[token] ?? fallbacks.foreground));
	const tint = (token: string, alpha: number): string =>
		`#${hslToHex(readHsl(styles, token, fallbacks[token] ?? fallbacks.foreground), alpha)}`;

	const keyword = hex('code-keyword');
	const string = hex('code-string');
	const comment = hex('code-comment');
	const number = hex('code-number');
	const func = hex('code-function');
	const type = hex('code-type');
	const muted = hex('muted-foreground');
	const foreground = hex('card-foreground');

	monaco.editor.defineTheme(IDE_THEME_NAME, {
		base: theme === 'dark' ? 'vs-dark' : 'vs',
		inherit: true,
		rules: [
			{ token: 'comment', foreground: comment, fontStyle: 'italic' },
			{ token: 'keyword', foreground: keyword },
			{ token: 'keyword.control', foreground: keyword },
			{ token: 'keyword.operator', foreground: keyword },
			{ token: 'number', foreground: number },
			{ token: 'number.hex', foreground: number },
			{ token: 'number.float', foreground: number },
			{ token: 'string', foreground: string },
			{ token: 'string.escape', foreground: string },
			{ token: 'type', foreground: type },
			{ token: 'type.identifier', foreground: type },
			{ token: 'identifier', foreground: func },
			{ token: 'entity.name.function', foreground: func },
			{ token: 'support.function', foreground: func },
			{ token: 'tag', foreground: keyword },
			{ token: 'attribute.name', foreground: func },
			{ token: 'attribute.value', foreground: string },
			{ token: 'delimiter', foreground: muted },
			{ token: 'delimiter.bracket', foreground: muted },
			{ token: 'operator', foreground: muted },
			{ token: 'variable', foreground: foreground },
		],
		colors: {
			'editor.background': tint('card', 1),
			'editor.foreground': `#${foreground}`,
			'editorLineNumber.foreground': tint('muted-foreground', 0.75),
			'editorLineNumber.activeForeground': `#${foreground}`,
			'editorCursor.foreground': tint('brand', 1),
			'editor.selectionBackground': tint('state-selected', 0.7),
			'editor.inactiveSelectionBackground': tint('state-selected-inactive', 0.7),
			'editor.selectionHighlightBackground': tint('state-hover', 0.5),
			'editor.lineHighlightBackground': tint('state-hover', 0.5),
			'editorGutter.background': tint('card', 1),
			'editorIndentGuide.background1': tint('border', 0.6),
			'editorIndentGuide.activeBackground1': tint('border', 1),
			'editorWhitespace.foreground': tint('border', 0.9),
			'editorWidget.background': tint('popover', 1),
			'editorWidget.border': tint('border', 1),
			'editorSuggestWidget.background': tint('popover', 1),
			'editorSuggestWidget.border': tint('border', 1),
			'editorSuggestWidget.selectedBackground': tint('state-selected', 0.8),
			'editorHoverWidget.background': tint('popover', 1),
			'editorHoverWidget.border': tint('border', 1),
			'minimap.background': tint('card', 1),
			'scrollbarSlider.background': tint('scrollbar-thumb', 0.4),
			'scrollbarSlider.hoverBackground': tint('scrollbar-thumb', 0.7),
			'scrollbarSlider.activeBackground': tint('scrollbar-thumb', 0.9),
			'editorBracketMatch.background': tint('ring', 0.25),
			'editorBracketMatch.border': tint('ring', 0.8),
			'diffEditor.border': tint('border', 1),
			'diffEditor.insertedTextBackground': tint('code-string', 0.18),
			'diffEditor.removedTextBackground': tint('code-number', 0.16),
		},
	});
	return IDE_THEME_NAME;
}
