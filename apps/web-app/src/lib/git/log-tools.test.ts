import { describe, expect, it } from 'vitest';
import type { CommitEntry } from '#lib/services/git';
import {
	authorInitials,
	buildRebasePlan,
	compareRange,
	moveRebaseRow,
	selectedCommitRanges,
	serializeRebaseRows,
} from './log-tools';

function commit(id: string, parents: string[], subject = id): CommitEntry {
	return {
		id,
		shortId: id.slice(0, 7),
		subject,
		body: '',
		author: 'Ada Lovelace',
		email: 'ada@example.com',
		authorTimestamp: 0,
		committerName: 'Ada Lovelace',
		committerEmail: 'ada@example.com',
		committerTimestamp: 0,
		parents,
		displayParents: parents,
		refs: {
			head: false,
			headBranch: null,
			localBranches: [],
			remoteBranches: [],
			tags: [],
		},
	};
}

const commits = [
	commit('c4', ['c3']),
	commit('c3', ['c2']),
	commit('c2', ['c1']),
	commit('c1', []),
];

describe('log tools', () => {
	it('builds an oldest-first rebase plan from a selected commit', () => {
		const plan = buildRebasePlan(commits, 'c2');
		expect(plan?.base).toBe('c1');
		expect(plan?.rows.map((row) => row.commit)).toEqual(['c2', 'c3', 'c4']);
		expect(plan?.rows.every((row) => row.command === 'pick')).toBe(true);
	});

	it('reorders rows and serializes only command and commit', () => {
		const plan = buildRebasePlan(commits, 'c2');
		if (!plan) return;
		const moved = moveRebaseRow(plan.rows, 'c2', 1);
		expect(moved.map((row) => row.commit)).toEqual(['c3', 'c2', 'c4']);
		expect(moveRebaseRow(moved, 'c3', -1)).toEqual(moved);
		expect(serializeRebaseRows(moved)).toBe(
			'[{"command":"pick","commit":"c3"},{"command":"pick","commit":"c2"},{"command":"pick","commit":"c4"}]',
		);
	});

	it('derives a compare range older to newer', () => {
		expect(compareRange(['c4', 'c2'], commits)).toEqual({ from: 'c2', to: 'c4' });
		expect(compareRange(['c2', 'c4'], commits)).toEqual({ from: 'c2', to: 'c4' });
		expect(compareRange(['c4'], commits)).toBeNull();
	});

	it('orders selected commit ranges oldest first with a root fallback', () => {
		expect(selectedCommitRanges(['c3', 'c1'], commits)).toEqual([
			{ commit: 'c1', parent: '4b825dc642cb6eb9a060e54bf8d69288fbee4904' },
			{ commit: 'c3', parent: 'c2' },
		]);
	});

	it('derives compact author initials', () => {
		expect(authorInitials('Ada Lovelace')).toBe('AL');
		expect(authorInitials('ada')).toBe('AD');
		expect(authorInitials('  ')).toBe('?');
	});
});
