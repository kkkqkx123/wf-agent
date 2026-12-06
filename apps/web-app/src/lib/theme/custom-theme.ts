import type { CustomTheme } from '#lib/stores/preferences.svelte';

/** Tokens a user theme may override; everything else falls back to the built-in palettes. */
export const CUSTOM_THEME_TOKENS = [
	'background',
	'foreground',
	'card',
	'card-foreground',
	'popover',
	'popover-foreground',
	'primary',
	'primary-foreground',
	'secondary',
	'secondary-foreground',
	'muted',
	'muted-foreground',
	'accent',
	'accent-foreground',
	'border',
	'border-strong',
	'input',
	'ring',
	'sidebar',
	'sidebar-foreground',
	'sidebar-border',
	'brand',
	'brand-foreground',
	'state-hover',
	'state-selected',
	'state-selected-inactive',
	'state-current',
] as const;

const HSL_CHANNELS = /^\d{1,3}(\.\d+)?\s+\d{1,3}(\.\d+)?%\s+\d{1,3}(\.\d+)?%$/;

export function isCustomThemeToken(value: string): boolean {
	return (CUSTOM_THEME_TOKENS as readonly string[]).includes(value);
}

export function validateCustomTheme(value: unknown): value is CustomTheme {
	if (!value || typeof value !== 'object') return false;
	const theme = value as Record<string, unknown>;
	if (typeof theme.name !== 'string' || !theme.name.trim()) return false;
	if (theme.mode !== 'light' && theme.mode !== 'dark') return false;
	if (!theme.tokens || typeof theme.tokens !== 'object') return false;
	const entries = Object.entries(theme.tokens as Record<string, unknown>);
	if (entries.length === 0) return false;
	return entries.every(
		([key, token]) =>
			isCustomThemeToken(key) && typeof token === 'string' && HSL_CHANNELS.test(token.trim()),
	);
}

/** Parse an imported theme JSON document. Returns the first actionable error. */
export function parseCustomTheme(text: string): { theme?: CustomTheme; error?: string } {
	let parsed: unknown;
	try {
		parsed = JSON.parse(text);
	} catch {
		return { error: 'Invalid JSON' };
	}
	if (!parsed || typeof parsed !== 'object') return { error: 'Theme must be an object' };
	const candidate = parsed as Record<string, unknown>;
	if (typeof candidate.name !== 'string' || !candidate.name.trim()) {
		return { error: 'Missing theme name' };
	}
	if (candidate.mode !== 'light' && candidate.mode !== 'dark') {
		return { error: 'mode must be light or dark' };
	}
	if (!candidate.tokens || typeof candidate.tokens !== 'object') {
		return { error: 'Missing tokens object' };
	}
	const tokens: Record<string, string> = {};
	for (const [key, value] of Object.entries(candidate.tokens as Record<string, unknown>)) {
		if (!isCustomThemeToken(key)) return { error: `Unknown token: ${key}` };
		if (typeof value !== 'string' || !HSL_CHANNELS.test(value.trim())) {
			return { error: `Invalid HSL channels for ${key}` };
		}
		tokens[key] = value.trim();
	}
	if (Object.keys(tokens).length === 0) return { error: 'Theme has no tokens' };
	return { theme: { name: candidate.name.trim(), mode: candidate.mode, tokens } };
}
