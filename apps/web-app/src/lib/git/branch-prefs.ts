export interface BranchPrefs {
	favorites: string[];
	trunk: string | null;
}

type Stored = Pick<Storage, 'getItem' | 'setItem'>;

const STORAGE_KEY = 'wf.ide.v1.git.branchPrefs';

function storage(): Stored | undefined {
	if (typeof localStorage === 'undefined') return undefined;
	return localStorage;
}

export function emptyBranchPrefs(): BranchPrefs {
	return { favorites: [], trunk: null };
}

/** Normalize untrusted stored data into a valid preference record. */
export function normalizeBranchPrefs(raw: unknown): BranchPrefs {
	if (!raw || typeof raw !== 'object') return emptyBranchPrefs();
	const record = raw as Record<string, unknown>;
	const favorites: string[] = [];
	if (Array.isArray(record.favorites)) {
		for (const entry of record.favorites) {
			if (typeof entry !== 'string') continue;
			const name = entry.trim();
			if (name && !favorites.includes(name)) favorites.push(name);
		}
	}
	const trunk =
		typeof record.trunk === 'string' && record.trunk.trim() ? record.trunk.trim() : null;
	return { favorites, trunk };
}

function readAll(store: Stored | undefined): Record<string, unknown> {
	if (!store) return {};
	try {
		const raw = store.getItem(STORAGE_KEY);
		if (!raw) return {};
		const parsed = JSON.parse(raw) as unknown;
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
		return parsed as Record<string, unknown>;
	} catch {
		return {};
	}
}

function writeAll(map: Record<string, unknown>, store: Stored | undefined): void {
	if (!store) return;
	try {
		store.setItem(STORAGE_KEY, JSON.stringify(map));
	} catch {
		// Storage may be unavailable; preferences then live for the session.
	}
}

/** Preferences for one repository root; missing or corrupt entries fall back to empty. */
export function readBranchPrefs(root: string, store: Stored | undefined = storage()): BranchPrefs {
	if (!root) return emptyBranchPrefs();
	const all = readAll(store);
	return normalizeBranchPrefs(all[root]);
}

export function writeBranchPrefs(
	root: string,
	prefs: BranchPrefs,
	store: Stored | undefined = storage(),
): void {
	if (!root) return;
	const all = readAll(store);
	const normalized = normalizeBranchPrefs(prefs);
	if (normalized.favorites.length === 0 && normalized.trunk === null) delete all[root];
	else all[root] = normalized;
	writeAll(all, store);
}

/** Toggle one branch in the favorites list. */
export function toggleFavorite(prefs: BranchPrefs, name: string): BranchPrefs {
	const trimmed = name.trim();
	if (!trimmed) return prefs;
	const favorites = prefs.favorites.includes(trimmed)
		? prefs.favorites.filter((entry) => entry !== trimmed)
		: [...prefs.favorites, trimmed];
	return { ...prefs, favorites };
}

/** Pin a branch as trunk, or clear the pin when the same branch is passed again. */
export function toggleTrunk(prefs: BranchPrefs, name: string): BranchPrefs {
	const trimmed = name.trim();
	if (!trimmed) return prefs;
	return { ...prefs, trunk: prefs.trunk === trimmed ? null : trimmed };
}

export function isFavorite(prefs: BranchPrefs, name: string): boolean {
	return prefs.favorites.includes(name);
}
