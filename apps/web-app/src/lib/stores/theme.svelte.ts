import { browser } from '$app/env';
import { CUSTOM_THEME_TOKENS } from '#lib/theme/custom-theme';
import { preferences, type ThemeMode } from './preferences.svelte';

export const systemPreference = $state({ dark: false });

const FALLBACK_META: Record<'light' | 'dark', string> = {
	light: '#f5f6f9',
	dark: '#111418',
};

export function resolvedTheme(): 'light' | 'dark' {
	const mode: ThemeMode = preferences.theme;
	if (mode === 'system') return systemPreference.dark ? 'dark' : 'light';
	return mode;
}

export function applyTheme(theme: 'light' | 'dark'): void {
	if (!browser) return;
	const root = document.documentElement;
	root.classList.toggle('dark', theme === 'dark');
	root.style.colorScheme = theme;
	root.dataset.preset = preferences.themePreset;
	root.dataset.accent = preferences.accent;

	for (const token of CUSTOM_THEME_TOKENS) {
		root.style.removeProperty(`--${token}`);
	}
	const custom = preferences.customTheme;
	if (preferences.themePreset === 'custom' && custom && custom.mode === theme) {
		for (const [token, value] of Object.entries(custom.tokens)) {
			root.style.setProperty(`--${token}`, value);
		}
	}

	const channels = getComputedStyle(root).getPropertyValue('--background').trim();
	const meta = document.querySelector('meta[name="theme-color"]');
	if (meta) meta.setAttribute('content', channels ? `hsl(${channels})` : FALLBACK_META[theme]);
}

export function applyFontScale(scale: number): void {
	if (!browser) return;
	document.documentElement.style.setProperty('--font-scale', String(scale));
}

export function applySpaceScale(scale: number): void {
	if (!browser) return;
	document.documentElement.style.setProperty('--space-scale', String(scale));
}

/** Subscribes to OS color-scheme changes; returns the unsubscribe hook. */
export function listenToSystemTheme(): () => void {
	if (!browser) return () => {};
	const query = window.matchMedia('(prefers-color-scheme: dark)');
	systemPreference.dark = query.matches;
	const onChange = (event: MediaQueryListEvent): void => {
		systemPreference.dark = event.matches;
	};
	query.addEventListener('change', onChange);
	return () => query.removeEventListener('change', onChange);
}
