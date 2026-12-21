import { describe, expect, it } from 'vitest';
import {
	groupForPanel,
	hunksOfDiffFile,
	PANEL_GROUPS,
	PANEL_ORDER,
	rangeSlice,
	selectableIndices,
} from './workbench.svelte';
import { git } from '#lib/stores/git.svelte';
import type { DiffFile } from '#lib/types/diff';

function fileWith(lines: DiffFile['lines']): DiffFile {
	return {
		path: 'a.txt',
		kind: 'modified',
		lines,
		additions: 0,
		deletions: 0,
		binary: false,
		truncated: false,
	};
}

describe('staging selection helpers', () => {
	it('splits flattened rows back into per-hunk content rows', () => {
		const file = fileWith([
			{ type: 'meta', text: '@@ -1,2 +1,2 @@' },
			{ type: 'context', text: 'ctx' },
			{ type: 'del', text: 'old' },
			{ type: 'meta', text: '@@ -10,2 +10,2 @@' },
			{ type: 'add', text: 'new' },
		]);
		const hunks = hunksOfDiffFile(file);
		expect(hunks.length).toBe(2);
		expect(hunks[0].length).toBe(2);
		expect(hunks[1].length).toBe(1);
	});

	it('marks only added or removed rows as selectable', () => {
		const rows = [
			{ type: 'context', text: 'ctx' },
			{ type: 'del', text: 'old' },
			{ type: 'add', text: 'new' },
		] as DiffFile['lines'];
		expect(selectableIndices(rows)).toEqual([1, 2]);
	});

	it('returns no hunks for binary views', () => {
		const file = fileWith([]);
		file.binary = true;
		expect(hunksOfDiffFile(file)).toEqual([]);
	});
});

describe('conflicts panel membership', () => {
	it('lives in the workspace group right after files', () => {
		const workspace = PANEL_GROUPS.find((group) => group.id === 'workspace');
		expect(workspace?.panels).toEqual(['files', 'conflicts', 'worktrees', 'submodules']);
		expect(groupForPanel('conflicts').id).toBe('workspace');
	});

	it('stays in the keyboard cycle while status stays out', () => {
		expect(PANEL_ORDER).toEqual(['files', 'conflicts', 'branches', 'commits', 'stash']);
		expect(PANEL_ORDER).toContain('conflicts');
		expect(PANEL_ORDER).not.toContain('status');
		expect(PANEL_ORDER).not.toContain('remotes');
	});

	it('places remote branches in the reference group without taking a cycle slot', () => {
		const refs = PANEL_GROUPS.find((group) => group.id === 'refs');
		expect(refs?.panels).toEqual(['branches', 'remoteBranches', 'remotes', 'tags']);
		expect(groupForPanel('remoteBranches').id).toBe('refs');
		expect(PANEL_ORDER).not.toContain('remoteBranches');
	});
});

describe('range selection helper', () => {
	it('slices inclusively in either direction and ignores missing anchors', () => {
		const ids = ['a', 'b', 'c', 'd'];
		expect(rangeSlice(ids, 'b', 'd')).toEqual(['b', 'c', 'd']);
		expect(rangeSlice(ids, 'c', 'a')).toEqual(['a', 'b', 'c']);
		expect(rangeSlice(ids, 'a', 'a')).toEqual(['a']);
		expect(rangeSlice(ids, 'missing', 'a')).toEqual([]);
	});
});

describe('conflicts selection mapping', () => {
	it('shares the file selection with the files panel', () => {
		git.select('files', null);
		git.select('conflicts', 'a.txt');
		expect(git.selectionFor('conflicts')).toBe('a.txt');
		expect(git.selectionFor('files')).toBe('a.txt');
		git.select('files', 'b.txt');
		expect(git.selectionFor('conflicts')).toBe('b.txt');
		git.select('files', null);
	});
});
