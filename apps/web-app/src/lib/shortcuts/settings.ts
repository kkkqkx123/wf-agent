/**
 * Persistence for user shortcut overrides. Overrides map an action id to
 * either a replacement hotkey string or `null` (disabled). Stored in
 * localStorage under a versioned key; a corrupt entry falls back to
 * defaults instead of breaking the app.
 *
 * The live view is a SvelteMap so hotkey registrations and keycap displays
 * can read it inside effects/templates: saving an override updates active
 * bindings immediately, without a page reload.
 */

import { SvelteMap } from 'svelte/reactivity';

const STORAGE_KEY = 'wf.shortcuts.overrides.v1';

export type ShortcutOverrides = Record<string, string | null>;

/** Reactive view of the persisted overrides; read inside effects/templates. */
export const shortcutOverridesStore = new SvelteMap<string, string | null>();

let hydrated = false;

/** Parse and sanitize a raw overrides record; corrupt values are dropped. */
function sanitize(raw: string): ShortcutOverrides {
	const parsed: unknown = JSON.parse(raw);
	if (typeof parsed !== 'object' || parsed === null) return {};
	const overrides: ShortcutOverrides = {};
	for (const [id, value] of Object.entries(parsed as Record<string, unknown>)) {
		if (typeof value === 'string' && value.length > 0) {
			overrides[id] = value;
		} else if (value === null) {
			overrides[id] = null;
		}
	}
	return overrides;
}

/**
 * Seed the reactive store from localStorage. Runs once at module load in the
 * browser; safe to call again (idempotent), which lets tests re-hydrate
 * after installing a fresh storage stub.
 */
export function hydrateShortcutOverrides(): void {
	if (hydrated || typeof window === 'undefined') return;
	hydrated = true;
	try {
		const raw = window.localStorage.getItem(STORAGE_KEY);
		if (!raw) return;
		for (const [id, value] of Object.entries(sanitize(raw))) {
			shortcutOverridesStore.set(id, value);
		}
	} catch {
		// Corrupt entry: keep defaults instead of breaking the app.
	}
}

if (typeof window !== 'undefined') {
	hydrateShortcutOverrides();
}

/** Current overrides as a plain record (a snapshot of the reactive store). */
export function loadShortcutOverrides(): ShortcutOverrides {
	hydrateShortcutOverrides();
	return Object.fromEntries(shortcutOverridesStore);
}

/** Replace the full override set: updates the store (reactively) and persists. */
export function saveShortcutOverrides(overrides: ShortcutOverrides): void {
	if (typeof window === 'undefined') return;
	shortcutOverridesStore.clear();
	for (const [id, value] of Object.entries(overrides)) {
		shortcutOverridesStore.set(id, value);
	}
	try {
		window.localStorage.setItem(STORAGE_KEY, JSON.stringify(overrides));
	} catch {
		// Storage may be unavailable (private mode / quota); overrides then
		// only live for the current page session.
	}
}
