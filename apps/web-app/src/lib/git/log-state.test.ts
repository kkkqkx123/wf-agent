import { describe, expect, it } from 'vitest';
import {
	applyCommitPage,
	clickSelection,
	CommitDetailCache,
	emptyLogDoc,
	moveSelectionByKey,
} from './log-state';
import type { CommitEntry } from '#lib/services/git';

function commit(id: string, parents: string[] = [], displayParents = parents): CommitEntry {
	return {
		id,
		shortId: id.slice(0, 7),
		author: 'Ada',
		email: 'ada@example.com',
		authorTimestamp: 1_700_000_000,
		committerName: 'Ada',
		committerEmail: 'ada@example.com',
		committerTimestamp: 1_700_000_000,
		subject: id,
		body: '',
		parents,
		displayParents,
		refs: {
			head: false,
			headBranch: null,
			localBranches: [],
			remoteBranches: [],
			tags: [],
		},
	};
}

describe('log document paging', () => {
	it('replaces rows on a fresh page and appends with dedupe and graph tail seed', () => {
		const firstPage = [commit('m', ['a', 'b']), commit('a', ['base']), commit('b', ['base'])];
		let state = applyCommitPage(emptyLogDoc(), firstPage, {
			append: false,
			pageSize: 3,
			maxRows: 10,
		});
		expect(state.commits.map((row) => row.id)).toEqual(['m', 'a', 'b']);
		expect(state.hasMore).toBe(true);
		expect(state.graphTail.filter(Boolean)).toHaveLength(2);
		expect(state.selected).toEqual(['m']);

		const secondPage = [commit('base', [])];
		state = applyCommitPage(state, secondPage, { append: true, pageSize: 3, maxRows: 10 });
		expect(state.commits.map((row) => row.id)).toEqual(['m', 'a', 'b', 'base']);
		expect(state.graphRows).toHaveLength(4);
		expect(state.graphRows[3]?.lane).toBe(0);
		expect(state.hasMore).toBe(false);

		state = applyCommitPage(state, [commit('base', [])], {
			append: true,
			pageSize: 1,
			maxRows: 10,
		});
		expect(state.commits).toHaveLength(4);
	});

	it('uses display parents for graph lanes when a filter rewrote the parent chain', () => {
		const state = applyCommitPage(
			emptyLogDoc(),
			[commit('child', ['hidden'], ['base']), commit('base', [])],
			{ append: false, pageSize: 2, maxRows: 10 },
		);
		expect(state.graphRows.map((row) => row.lane)).toEqual([0, 0]);
	});

	it('stops appending at the row cap and marks the cap', () => {
		const rows = [commit('a', []), commit('b', [])];
		const state = applyCommitPage(emptyLogDoc(), rows, {
			append: false,
			pageSize: 1,
			maxRows: 2,
		});
		expect(state.reachedCap).toBe(true);
		expect(state.hasMore).toBe(false);
	});

	it('keeps existing selection across a reload when the commit still exists', () => {
		let state = applyCommitPage(emptyLogDoc(), [commit('a'), commit('b')], {
			append: false,
			pageSize: 2,
			maxRows: 10,
		});
		state = { ...state, selected: ['b'] };
		state = applyCommitPage(state, [commit('b'), commit('c')], {
			append: false,
			pageSize: 2,
			maxRows: 10,
		});
		expect(state.selected).toEqual(['b']);
		state = applyCommitPage(state, [commit('c')], {
			append: false,
			pageSize: 2,
			maxRows: 10,
		});
		expect(state.selected).toEqual(['c']);
	});
});

describe('log selection semantics', () => {
	const ids = ['c5', 'c4', 'c3', 'c2', 'c1'];

	it('handles single, toggle and range clicks', () => {
		let state = clickSelection({ selected: [], anchor: null }, ids, 'c4', 'single');
		expect(state).toEqual({ selected: ['c4'], anchor: 'c4' });
		state = clickSelection(state, ids, 'c2', 'range');
		expect(state).toEqual({ selected: ['c4', 'c3', 'c2'], anchor: 'c4' });
		state = clickSelection(state, ids, 'c5', 'toggle');
		expect(state.selected).toEqual(['c4', 'c3', 'c2', 'c5']);
		state = clickSelection(state, ids, 'c3', 'toggle');
		expect(state.selected).toEqual(['c4', 'c2', 'c5']);
	});

	it('moves with arrows, paging and edges', () => {
		let state: { selected: string[]; anchor: string | null } = {
			selected: ['c4'],
			anchor: 'c4',
		};
		state = moveSelectionByKey(state, ids, 'ArrowDown', 2)!;
		expect(state.selected).toEqual(['c3']);
		state = moveSelectionByKey(state, ids, 'PageDown', 2)!;
		expect(state.selected).toEqual(['c1']);
		expect(moveSelectionByKey(state, ids, 'ArrowDown', 2)).toBeNull();
		expect(moveSelectionByKey(state, ids, 'Home', 2)?.selected).toEqual(['c5']);
		expect(moveSelectionByKey(state, ids, 'End', 2)?.selected).toEqual(['c1']);
	});
});

describe('commit detail cache', () => {
	it('evicts the oldest entry past its bound and clears by connection', () => {
		const cache = new CommitDetailCache(2);
		cache.set('/a', 'c1', []);
		cache.set('/a', 'c2', []);
		cache.set('/b', 'c3', []);
		expect(cache.get('/a', 'c1')).toBeUndefined();
		expect(cache.get('/a', 'c2')).toEqual([]);
		expect(cache.get('/b', 'c3')).toEqual([]);
		cache.clearConn('/a');
		expect(cache.get('/a', 'c2')).toBeUndefined();
		expect(cache.get('/b', 'c3')).toEqual([]);
	});
});
