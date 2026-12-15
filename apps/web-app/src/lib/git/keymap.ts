/**
 * Per-action single-key overrides for the git page. The git handler
 * dispatches on single printable characters (plus the structural Space /
 * Enter / g-prefix keys, which stay fixed), so an override maps an action
 * id to exactly one character. Stored in localStorage under a versioned
 * key; corrupt entries fall back to catalog defaults. Resolution is
 * context-local: the same key may drive different actions in different
 * panels, and conflicts are only reported within shared contexts.
 */

const STORAGE_KEY = 'wf.git.keymap.v1';

export type GitKeymap = Record<string, string>;

type Stored = Pick<Storage, 'getItem' | 'setItem'>;

function storage(): Stored | undefined {
	if (typeof localStorage === 'undefined') return undefined;
	return localStorage;
}

export function loadGitKeymap(): GitKeymap {
	const store = storage();
	if (!store) return {};
	try {
		const raw = store.getItem(STORAGE_KEY);
		if (!raw) return {};
		const parsed: unknown = JSON.parse(raw);
		if (typeof parsed !== 'object' || parsed === null) return {};
		const map: GitKeymap = {};
		for (const [id, value] of Object.entries(parsed as Record<string, unknown>)) {
			if (typeof value === 'string' && value.length === 1) map[id] = value;
		}
		return map;
	} catch {
		return {};
	}
}

function persist(map: GitKeymap): void {
	try {
		storage()?.setItem(STORAGE_KEY, JSON.stringify(map));
	} catch {
		// Storage may be unavailable; overrides then live for the session.
	}
}

/** Set (or with `null`, clear) the single-key override for an action. */
export function setGitKeyOverride(id: string, key: string | null): void {
	const map = loadGitKeymap();
	if (key === null) delete map[id];
	else map[id] = key;
	persist(map);
}

/** Raw override for an action, if the user remapped its single key. */
export function gitKeyOverride(id: string): string | undefined {
	const override = loadGitKeymap()[id];
	return typeof override === 'string' && override.length === 1 ? override : undefined;
}

/** Effective single-key aliases for an action: override wins over catalog. */
export function effectiveKeys(id: string, fallback: readonly string[]): string[] {
	const override = gitKeyOverride(id);
	if (override !== undefined) return [override];
	return [...fallback];
}
