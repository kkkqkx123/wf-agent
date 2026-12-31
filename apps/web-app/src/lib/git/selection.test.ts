import { describe, expect, it } from 'vitest';
import type {
	BranchEntry,
	CommitEntry,
	GitFile,
	LineCountEntry,
	RepoMeta,
} from '#lib/services/git';
import {
	availableOperationActions,
	branchPickerGroups,
	buildCommitRequest,
	changeTreeEntries,
	commitBlocker,
	defaultSelectedPaths,
	groupChangeFiles,
	lineDeltaFor,
	operationActionIds,
	reconcileSelection,
	serializeHunkLines,
	splitSelectionHunks,
	stashGroups,
	syncPrimaryAction,
	toggleHunkBlock,
	toggleHunkLine,
	toggleSelectedPath,
	undoCommitTarget,
} from './selection';

function file(path: string, staged: string, unstaged: string): GitFile {
	return { path, staged, unstaged, renamedFrom: null };
}

function meta(overrides: Partial<RepoMeta>): RepoMeta {
	return {
		name: 'repo',
		root: '/repo',
		gitCommonDir: '/repo/.git',
		branch: 'main',
		upstream: 'origin/main',
		ahead: 0,
		behind: 0,
		head: 'head',
		bare: false,
		operation: { state: 'none', rebaseCurrent: null, rebaseTotal: null, messageDraft: null },
		userEmail: null,
		upstreamRewritten: false,
		trust: {
			state: 'trusted',
			fingerprint: 'fp',
			approvedFingerprint: null,
			ignored: false,
			items: [],
		},
		...overrides,
	};
}

describe('groupChangeFiles', () => {
	it('groups selection mode into conflict, changes and untracked', () => {
		const files = [
			file('a', 'M', '.'),
			file('b', '.', 'M'),
			file('c', '?', '?'),
			file('d', 'U', 'U'),
		];
		const groups = groupChangeFiles(files, 'select');
		expect(groups.map((group) => group.id)).toEqual(['conflicted', 'changes', 'untracked']);
		expect(groups[1]?.files.map((entry) => entry.path)).toEqual(['a', 'b']);
	});

	it('groups index mode into conflict, staged and changes', () => {
		const files = [
			file('a', 'M', '.'),
			file('b', '.', 'M'),
			file('c', 'M', 'M'),
			file('d', '?', '?'),
		];
		const groups = groupChangeFiles(files, 'index');
		expect(groups.map((group) => group.id)).toEqual(['staged', 'changes']);
		expect(groups[0]?.files.map((entry) => entry.path)).toEqual(['a', 'c']);
		expect(groups[1]?.files.map((entry) => entry.path)).toEqual(['b', 'c', 'd']);
	});
});

describe('changeTreeEntries', () => {
	it('keeps flat rows for flat layout and folds directories for tree layout', () => {
		const files = [
			file('src/a.ts', 'M', '.'),
			file('src/nested/b.ts', 'M', '.'),
			file('root.ts', 'M', '.'),
		];
		expect(changeTreeEntries(files, 'flat', new Set()).map((entry) => entry.kind)).toEqual([
			'file',
			'file',
			'file',
		]);
		const expanded = changeTreeEntries(files, 'tree', new Set());
		expect(expanded[0]).toMatchObject({ kind: 'dir', path: 'src', depth: 0, fileCount: 2 });
		expect(
			expanded.map((entry) => (entry.kind === 'dir' ? `d:${entry.path}` : entry.file.path)),
		).toEqual(['d:src', 'd:src/nested', 'src/nested/b.ts', 'src/a.ts', 'root.ts']);
		const collapsed = changeTreeEntries(files, 'tree', new Set(['src']));
		expect(
			collapsed.map((entry) => (entry.kind === 'dir' ? `d:${entry.path}` : entry.file.path)),
		).toEqual(['d:src', 'root.ts']);
	});
});

describe('selection reconciliation', () => {
	it('defaults tracked rows checked and untracked unchecked', () => {
		const files = [
			file('a', 'M', '.'),
			file('b', '.', 'M'),
			file('c', '?', '?'),
			file('d', 'U', 'U'),
		];
		expect(defaultSelectedPaths(files, 'select')).toEqual(['a', 'b']);
		expect(defaultSelectedPaths(files, 'index')).toEqual([]);
	});

	it('keeps existing checked state and leaves new untracked unchecked', () => {
		const previousFiles = [file('a', 'M', '.'), file('c', '?', '?')];
		const nextFiles = [
			file('a', 'M', '.'),
			file('b', 'M', '.'),
			file('c', '?', '?'),
			file('d', '?', '?'),
		];
		expect(reconcileSelection(['a'], previousFiles, nextFiles, 'select')).toEqual(['a', 'b']);
		expect(reconcileSelection(['c'], previousFiles, nextFiles, 'select')).toEqual(['b', 'c']);
	});

	it('toggles one path without mutating input', () => {
		const before = ['a'];
		expect(toggleSelectedPath(before, 'b')).toEqual(['a', 'b']);
		expect(toggleSelectedPath(before, 'a')).toEqual([]);
		expect(before).toEqual(['a']);
	});
});

describe('commit gating and requests', () => {
	const files = [file('a', 'M', '.'), file('b', '.', 'M'), file('c', '?', '?')];

	it('blocks on unresolved conflicts, amendments in selection mode and empty input', () => {
		expect(
			commitBlocker({
				mode: 'select',
				message: 'msg',
				selected: ['a'],
				files,
				unresolvedConflicts: ['x'],
				busy: false,
				amend: false,
			}),
		).toBe('unresolved-conflicts');
		expect(
			commitBlocker({
				mode: 'select',
				message: 'msg',
				selected: ['a'],
				files,
				unresolvedConflicts: [],
				busy: false,
				amend: true,
			}),
		).toBe('amend-requires-index');
		expect(
			commitBlocker({
				mode: 'select',
				message: '  ',
				selected: ['a'],
				files,
				unresolvedConflicts: [],
				busy: false,
				amend: false,
			}),
		).toBe('empty-message');
		expect(
			commitBlocker({
				mode: 'index',
				message: 'msg',
				selected: [],
				files: [file('c', '?', '?')],
				unresolvedConflicts: [],
				busy: false,
				amend: false,
			}),
		).toBe('nothing-staged');
	});

	it('builds direct commit paths only for selection mode and supports flags', () => {
		expect(
			buildCommitRequest({
				mode: 'select',
				message: 'msg',
				selected: ['a', 'c'],
				files,
				amend: false,
				signoff: true,
				noVerify: true,
			}),
		).toEqual({
			action: 'commit.direct',
			params: { message: 'msg', signoff: 'true', no_verify: 'true', paths: 'a\nc' },
		});
		expect(
			buildCommitRequest({
				mode: 'index',
				message: 'msg',
				selected: [],
				files,
				amend: false,
				signoff: false,
				noVerify: false,
			}),
		).toEqual({ action: 'commit', params: { message: 'msg' } });
		expect(
			buildCommitRequest({
				mode: 'index',
				message: 'msg',
				selected: [],
				files,
				amend: true,
				signoff: false,
				noVerify: false,
			}),
		).toEqual({ action: 'commit.amend', params: { message: 'msg' } });
		expect(
			buildCommitRequest({
				mode: 'select',
				message: 'msg',
				selected: ['missing'],
				files,
				amend: false,
				signoff: false,
				noVerify: false,
			}),
		).toBeNull();
	});
});

describe('line deltas', () => {
	const entry: LineCountEntry = {
		path: 'a',
		stagedAdditions: 2,
		stagedDeletions: 1,
		unstagedAdditions: 3,
		unstagedDeletions: 4,
		binary: false,
	};

	it('selects the matching side and sums in selection mode', () => {
		expect(lineDeltaFor(file('a', 'M', 'M'), 'staged', entry)).toEqual({
			additions: 2,
			deletions: 1,
		});
		expect(lineDeltaFor(file('a', 'M', 'M'), 'changes', entry)).toEqual({
			additions: 3,
			deletions: 4,
		});
		expect(lineDeltaFor(file('a', 'M', 'M'), 'conflicted', entry)).toEqual({
			additions: 5,
			deletions: 5,
		});
	});

	it('treats binary or missing entries as unknown instead of zero', () => {
		expect(lineDeltaFor(file('a', 'M', '.'), 'staged', undefined)).toEqual({
			additions: null,
			deletions: null,
		});
		expect(lineDeltaFor(file('a', 'M', '.'), 'staged', { ...entry, binary: true })).toEqual({
			additions: null,
			deletions: null,
		});
	});
});

describe('sync and operation state', () => {
	it('derives the primary sync action from upstream divergence', () => {
		expect(syncPrimaryAction(null)).toBe('none');
		expect(syncPrimaryAction(meta({ upstream: null }))).toBe('publish');
		expect(syncPrimaryAction(meta({ ahead: 2, behind: 0 }))).toBe('push');
		expect(syncPrimaryAction(meta({ ahead: 0, behind: 1 }))).toBe('pull');
		expect(syncPrimaryAction(meta({ ahead: 1, behind: 1 }))).toBe('sync');
	});

	it('only exposes operations with registered lifecycle actions', () => {
		expect(operationActionIds('merge')).toEqual(['merge.continue', 'merge.abort']);
		expect(operationActionIds('rebase')).toContain('rebase.skip');
		expect(operationActionIds('cherry_pick')).toContain('cherry-pick.continue');
		expect(operationActionIds('revert')).toEqual([
			'revert.continue',
			'revert.skip',
			'revert.abort',
		]);
		expect(
			availableOperationActions('rebase', [
				{
					id: 'rebase.continue',
					danger: 'recoverable',
					params: [],
					available: true,
					reason: null,
					needsConfirm: false,
				},
				{
					id: 'rebase.skip',
					danger: 'destructive',
					params: [],
					available: false,
					reason: 'x',
					needsConfirm: true,
				},
			]),
		).toEqual(['rebase.continue', 'rebase.abort']);
	});
});

describe('branch, stash and undo helpers', () => {
	it('groups branches without duplicating the current branch in recent', () => {
		const branch = (name: string, overrides: Partial<BranchEntry> = {}): BranchEntry => ({
			name,
			current: false,
			remote: false,
			upstream: null,
			upstreamGone: false,
			ahead: 0,
			behind: 0,
			commit: 'c',
			timestamp: 1,
			subject: 's',
			...overrides,
		});
		const groups = branchPickerGroups(
			[branch('main', { current: true }), branch('feat'), branch('origin/main', { remote: true })],
			[{ name: 'v1', commit: 'c', timestamp: 1, message: '' }],
			['main', 'feat', 'missing'],
		);
		expect(groups.recent.map((entry) => entry.name)).toEqual(['feat']);
		expect(groups.local.map((entry) => entry.name)).toEqual(['feat']);
		expect(groups.remote.map((entry) => entry.name)).toEqual(['origin/main']);
		expect(groups.tags.map((entry) => entry.name)).toEqual(['v1']);
	});

	it('groups stash entries by their recorded branch', () => {
		expect(
			stashGroups([
				{ index: 0, id: '1', name: 'stash@{0}', branch: 'main', timestamp: 1, message: 'a' },
				{ index: 1, id: '2', name: 'stash@{1}', branch: 'main', timestamp: 2, message: 'b' },
				{ index: 2, id: '3', name: 'stash@{2}', branch: 'feat', timestamp: 3, message: 'c' },
			]),
		).toEqual([
			{ branch: 'main', entries: expect.arrayContaining([expect.objectContaining({ id: '1' })]) },
			{ branch: 'feat', entries: expect.arrayContaining([expect.objectContaining({ id: '3' })]) },
		]);
	});

	it('undoes only when the newest commit is still HEAD and has a parent', () => {
		const commit = (id: string, parents: string[]): CommitEntry => ({
			id,
			shortId: id.slice(0, 7),
			author: 'A',
			email: 'a@example.com',
			authorTimestamp: 1,
			committerName: 'A',
			committerEmail: 'a@example.com',
			committerTimestamp: 1,
			subject: 's',
			body: '',
			parents,
			displayParents: parents,
			refs: { head: false, headBranch: null, localBranches: [], remoteBranches: [], tags: [] },
		});
		expect(undoCommitTarget({ head: 'c2' }, commit('c2', ['c1']))).toBe('c1');
		expect(undoCommitTarget({ head: 'c3' }, commit('c2', ['c1']))).toBeNull();
		expect(undoCommitTarget({ head: 'c2' }, commit('c2', []))).toBeNull();
	});
});

describe('diff hunk selection', () => {
	const diffFile = {
		path: 'src/app.ts',
		kind: 'modified',
		additions: 2,
		deletions: 1,
		binary: false,
		truncated: false,
		lines: [
			{ type: 'meta' as const, text: '@@ -1,2 +1,3 @@' },
			{ type: 'context' as const, text: 'const a = 1;' },
			{ type: 'del' as const, text: 'const b = 2;' },
			{ type: 'add' as const, text: 'const b = 3;' },
			{ type: 'meta' as const, text: '@@ -10,1 +11,1 @@' },
			{ type: 'add' as const, text: 'const c = 4;' },
		],
	};

	it('splits hunks and indexes only content rows', () => {
		const blocks = splitSelectionHunks(diffFile);
		expect(blocks).toHaveLength(2);
		expect(blocks[0]?.header).toBe('@@ -1,2 +1,3 @@');
		expect(blocks[0]?.selectable).toEqual([1, 2]);
		expect(blocks[1]?.selectable).toEqual([0]);
		expect(blocks[1]?.rows[0]?.index).toBe(0);
	});

	it('toggles lines and whole hunk blocks', () => {
		expect(toggleHunkLine([], 1, [1, 2])).toEqual([1]);
		expect(toggleHunkLine([1], 1, [1, 2])).toEqual([]);
		expect(toggleHunkLine([], 0, [1, 2])).toEqual([]);
		expect(toggleHunkBlock([], [1, 2])).toEqual([1, 2]);
		expect(toggleHunkBlock([2, 1], [1, 2])).toEqual([]);
		expect(toggleHunkBlock([], [])).toEqual([]);
	});

	it('serializes selected lines as sorted unique indices', () => {
		expect(serializeHunkLines([3, 1, 3, 2])).toBe('1,2,3');
		expect(serializeHunkLines([])).toBe('');
	});
});

describe('partial selection commit', () => {
	const files = [file('a.ts', '.', 'M'), file('b.ts', '.', 'M'), file('new.ts', '?', '?')];

	it('keeps whole-file paths when no partial entries exist', () => {
		const request = buildCommitRequest({
			mode: 'select',
			message: 'msg',
			selected: ['a.ts'],
			files,
			amend: false,
			signoff: false,
			noVerify: false,
		});
		expect(request).toEqual({ action: 'commit.direct', params: { message: 'msg', paths: 'a.ts' } });
	});

	it('emits a selection array mixing whole files, hunks and lines', () => {
		const request = buildCommitRequest({
			mode: 'select',
			message: 'msg',
			selected: ['a.ts'],
			files,
			amend: false,
			signoff: false,
			noVerify: false,
			partial: {
				'a.ts': [{ hunkIndex: 1, lines: [2, 0] }],
				'b.ts': [
					{ hunkIndex: 0, lines: null },
					{ hunkIndex: 2, lines: [3] },
				],
			},
		});
		expect(request?.action).toBe('commit.direct');
		expect(request?.params.paths).toBeUndefined();
		expect(JSON.parse(request?.params.selection ?? '[]')).toEqual([
			{ path: 'a.ts', hunkIndex: 1, lines: '0,2' },
			{ path: 'b.ts', hunkIndex: 0 },
			{ path: 'b.ts', hunkIndex: 2, lines: '3' },
		]);
	});

	it('includes partial paths even when their file checkbox is unchecked', () => {
		const request = buildCommitRequest({
			mode: 'select',
			message: 'msg',
			selected: [],
			files,
			amend: false,
			signoff: false,
			noVerify: false,
			partial: { 'b.ts': [{ hunkIndex: 0, lines: null }] },
		});
		expect(JSON.parse(request?.params.selection ?? '[]')).toEqual([{ path: 'b.ts', hunkIndex: 0 }]);
	});

	it('ignores partial entries for unknown paths and keeps index mode untouched', () => {
		expect(
			buildCommitRequest({
				mode: 'select',
				message: 'msg',
				selected: [],
				files,
				amend: false,
				signoff: false,
				noVerify: false,
				partial: { 'gone.ts': [{ hunkIndex: 0, lines: null }] },
			}),
		).toBeNull();
		expect(
			buildCommitRequest({
				mode: 'index',
				message: 'msg',
				selected: [],
				files,
				amend: false,
				signoff: false,
				noVerify: false,
				partial: { 'a.ts': [{ hunkIndex: 0, lines: null }] },
			}),
		).toEqual({ action: 'commit', params: { message: 'msg' } });
	});

	it('treats partial paths as selected for the commit blocker', () => {
		expect(
			commitBlocker({
				mode: 'select',
				message: 'msg',
				selected: [],
				files,
				unresolvedConflicts: [],
				busy: false,
				amend: false,
			}),
		).toBe('no-selection');
		expect(
			commitBlocker({
				mode: 'select',
				message: 'msg',
				selected: [],
				files,
				unresolvedConflicts: [],
				busy: false,
				amend: false,
				partialPaths: ['a.ts'],
			}),
		).toBeNull();
		expect(
			commitBlocker({
				mode: 'select',
				message: 'msg',
				selected: [],
				files,
				unresolvedConflicts: [],
				busy: false,
				amend: false,
				partialPaths: ['gone.ts'],
			}),
		).toBe('no-selection');
	});
});
