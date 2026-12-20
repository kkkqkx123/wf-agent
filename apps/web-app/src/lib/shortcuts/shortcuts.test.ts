import { beforeEach, describe, expect, it, vi } from 'vitest';

/**
 * Tests for the reactive shortcut override store and the shared keycap
 * formatter. Module state (hydration flag, SvelteMap) is isolated per test
 * by resetting modules and importing a fresh instance after stubbing
 * window.localStorage.
 */

function stubStorage(initial: Record<string, string> = {}): Map<string, string> {
	const backing = new Map<string, string>(Object.entries(initial));
	const storage: Storage = {
		getItem: (key) => backing.get(key) ?? null,
		setItem: (key, value) => void backing.set(key, String(value)),
		removeItem: (key) => void backing.delete(key),
		clear: () => backing.clear(),
		key: (index) => [...backing.keys()][index] ?? null,
		get length() {
			return backing.size;
		},
	};
	vi.stubGlobal('window', { localStorage: storage });
	return backing;
}

beforeEach(() => {
	vi.resetModules();
	vi.unstubAllGlobals();
});

describe('shortcut override store', () => {
	it('hydrates persisted overrides from localStorage on load', async () => {
		stubStorage({
			'wf.shortcuts.overrides.v1': JSON.stringify({
				'app.commandPalette': 'Mod+P',
				'app.help': null,
			}),
		});
		const settings = await import('./settings');

		expect(settings.loadShortcutOverrides()).toEqual({
			'app.commandPalette': 'Mod+P',
			'app.help': null,
		});
		expect(settings.shortcutOverridesStore.get('app.commandPalette')).toBe('Mod+P');
		expect(settings.shortcutOverridesStore.get('app.help')).toBeNull();
	});

	it('falls back to an empty store for a corrupt localStorage entry', async () => {
		stubStorage({ 'wf.shortcuts.overrides.v1': '{not json' });
		const settings = await import('./settings');

		expect(settings.loadShortcutOverrides()).toEqual({});
	});

	it('drops invalid entry shapes instead of breaking the store', async () => {
		stubStorage({
			'wf.shortcuts.overrides.v1': JSON.stringify({
				'good.binding': 'Mod+P',
				'empty.binding': '',
				'number.binding': 7,
			}),
		});
		const settings = await import('./settings');

		expect(settings.loadShortcutOverrides()).toEqual({ 'good.binding': 'Mod+P' });
	});

	it('saveShortcutOverrides replaces the store and persists', async () => {
		const backing = stubStorage();
		const settings = await import('./settings');

		settings.saveShortcutOverrides({ 'app.help': 'F8', 'old.binding': null });

		expect(settings.loadShortcutOverrides()).toEqual({ 'app.help': 'F8', 'old.binding': null });
		expect(backing.get('wf.shortcuts.overrides.v1')).toBe(
			JSON.stringify({ 'app.help': 'F8', 'old.binding': null }),
		);
	});

	it('saving over an existing set clears dropped ids reactively', async () => {
		stubStorage();
		const settings = await import('./settings');
		settings.saveShortcutOverrides({ 'a.id': 'Mod+1', 'b.id': null });

		settings.saveShortcutOverrides({ 'a.id': null });

		expect(settings.loadShortcutOverrides()).toEqual({ 'a.id': null });
		expect(settings.shortcutOverridesStore.has('b.id')).toBe(false);
	});

	it('keeps the in-memory store when persistence fails', async () => {
		const backing = stubStorage();
		backing.set = () => {
			throw new Error('quota exceeded');
		};
		const settings = await import('./settings');

		expect(() => settings.saveShortcutOverrides({ 'app.help': 'F8' })).not.toThrow();
		expect(settings.loadShortcutOverrides()).toEqual({ 'app.help': 'F8' });
	});

	it('is a no-op without a window (server-side render)', async () => {
		const settings = await import('./settings');

		expect(settings.loadShortcutOverrides()).toEqual({});
		expect(() => settings.saveShortcutOverrides({ 'app.help': 'F8' })).not.toThrow();
		expect(settings.loadShortcutOverrides()).toEqual({});
	});
});

describe('formatShortcut', () => {
	it('renders compact symbol keycaps on macOS', async () => {
		const { formatShortcut } = await import('./display');

		expect(formatShortcut('Mod+K', 'mac')).toBe('⌘K');
		expect(formatShortcut('Shift+Mod+z', 'mac')).toBe('⇧⌘Z');
	});

	it('renders text labels on Windows and Linux', async () => {
		const { formatShortcut } = await import('./display');

		expect(formatShortcut('Mod+K', 'windows')).toBe('Ctrl+K');
		expect(formatShortcut('Mod+K', 'linux')).toBe('Ctrl+K');
		expect(formatShortcut('Shift+Mod+z', 'windows')).toBe('Ctrl+Shift+Z');
	});

	it('formats bare keys and escapes consistently', async () => {
		const { formatShortcut } = await import('./display');

		expect(formatShortcut('F1', 'mac')).toBe('F1');
		expect(formatShortcut('Escape', 'linux')).toBe('Esc');
		expect(formatShortcut('', 'mac')).toBe('');
	});
});
