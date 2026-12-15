import { beforeEach, describe, expect, it } from 'vitest';
import { gitKeyConflicts } from './bindings';
import {
	effectiveKeys,
	gitKeyOverride,
	loadGitKeymap,
	setGitKeyOverride,
} from './keymap';

function installStorage(): Map<string, string> {
	const store = new Map<string, string>();
	(globalThis as Record<string, unknown>).localStorage = {
		getItem: (key: string) => (store.has(key) ? (store.get(key) as string) : null),
		setItem: (key: string, value: string) => {
			store.set(key, String(value));
		},
		removeItem: (key: string) => {
			store.delete(key);
		},
		clear: () => store.clear(),
	};
	return store;
}

beforeEach(() => {
	installStorage();
});

describe('git keymap overrides', () => {
	it('falls back to catalog aliases without overrides', () => {
		expect(loadGitKeymap()).toEqual({});
		expect(effectiveKeys('stage.toggle', [' '])).toEqual([' ']);
		expect(gitKeyOverride('push')).toBeUndefined();
	});

	it('round-trips a single-key override and ignores invalid entries', () => {
		setGitKeyOverride('push', 'U');
		expect(effectiveKeys('push', ['P'])).toEqual(['U']);
		expect(loadGitKeymap()).toEqual({ push: 'U' });
		setGitKeyOverride('push', null);
		expect(effectiveKeys('push', ['P'])).toEqual(['P']);
		(globalThis as Record<string, unknown>).localStorage = {
			getItem: () => '{"push":"toolong","pull":42}',
			setItem: () => {},
			removeItem: () => {},
			clear: () => {},
		};
		expect(loadGitKeymap()).toEqual({});
	});

	it('reports conflicts only within shared contexts', () => {
		setGitKeyOverride('push', 'p');
		// `pull` shares the branches context with `push`.
		const hits = gitKeyConflicts('push', 'p').map((b) => b.id);
		expect(hits).toContain('pull');
		// Space is structural and never conflicts.
		expect(gitKeyConflicts('push', ' ')).toEqual([]);
	});

	it('rejects a panel action taking a global key, because global wins dispatch', () => {
		// `refresh` is global (r) and would shadow a files-panel override.
		const hits = gitKeyConflicts('stage.all', 'r').map((b) => b.id);
		expect(hits).toContain('refresh');
	});

	it('rejects a global action taking a panel key', () => {
		// `commit` is files-only (c); overriding global `refresh` to c collides.
		const hits = gitKeyConflicts('refresh', 'c').map((b) => b.id);
		expect(hits).toContain('commit');
	});

	it('allows two panel actions in disjoint contexts to share a key', () => {
		// `stage.all` is files-only, `stash.pop` is stash-only; no overlap.
		const hits = gitKeyConflicts('stage.all', 'p').map((b) => b.id);
		expect(hits).not.toContain('stash.pop');
	});
});
