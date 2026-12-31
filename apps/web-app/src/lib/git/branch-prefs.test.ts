import { describe, expect, it } from 'vitest';
import {
	emptyBranchPrefs,
	normalizeBranchPrefs,
	readBranchPrefs,
	toggleFavorite,
	toggleTrunk,
	writeBranchPrefs,
} from './branch-prefs';

function memoryStore(initial: Record<string, string> = {}) {
	const data = new Map(Object.entries(initial));
	return {
		getItem: (key: string) => data.get(key) ?? null,
		setItem: (key: string, value: string) => {
			data.set(key, value);
		},
	};
}

describe('branch prefs normalization', () => {
	it('drops malformed entries and duplicates', () => {
		expect(normalizeBranchPrefs(null)).toEqual(emptyBranchPrefs());
		expect(
			normalizeBranchPrefs({
				favorites: ['main', ' main ', '', 3, 'feature/x'],
				trunk: '  ',
			}),
		).toEqual({ favorites: ['main', 'feature/x'], trunk: null });
		expect(normalizeBranchPrefs({ favorites: 'nope', trunk: 'main' })).toEqual({
			favorites: [],
			trunk: 'main',
		});
	});

	it('toggles favorites and trunk without touching the other field', () => {
		let prefs = emptyBranchPrefs();
		prefs = toggleFavorite(prefs, 'feature/a');
		expect(prefs.favorites).toEqual(['feature/a']);
		prefs = toggleFavorite(prefs, 'feature/a');
		expect(prefs.favorites).toEqual([]);
		expect(toggleFavorite(prefs, '   ')).toBe(prefs);

		prefs = toggleTrunk(prefs, 'main');
		expect(prefs.trunk).toBe('main');
		prefs = toggleTrunk(prefs, 'main');
		expect(prefs.trunk).toBeNull();
	});
});

describe('branch prefs storage', () => {
	it('round-trips per repository root and removes empty records', () => {
		const store = memoryStore();
		writeBranchPrefs('/repo', { favorites: ['main', 'dev'], trunk: 'main' }, store);
		expect(readBranchPrefs('/repo', store)).toEqual({
			favorites: ['main', 'dev'],
			trunk: 'main',
		});
		expect(readBranchPrefs('/other', store)).toEqual(emptyBranchPrefs());

		writeBranchPrefs('/repo', emptyBranchPrefs(), store);
		expect(readBranchPrefs('/repo', store)).toEqual(emptyBranchPrefs());
	});

	it('falls back to empty preferences on corrupt storage', () => {
		const store = memoryStore({ 'wf.ide.v1.git.branchPrefs': '{not json' });
		expect(readBranchPrefs('/repo', store)).toEqual(emptyBranchPrefs());
		expect(readBranchPrefs('', store)).toEqual(emptyBranchPrefs());
	});
});
