import { describe, expect, it } from 'vitest';
import {
	authorSlot,
	branchGroups,
	buildFileHistoryQuery,
	buildLogQuery,
	buildRefTree,
	committedByOther,
	DEFAULT_LOG_FILTERS,
	flattenRefTree,
	groupFilesByDir,
	hasActiveFilters,
	LOG_MAX_ROWS,
	logDocId,
	LOG_PAGE_SIZE,
	matchesRevision,
	mergeCommitFiles,
	orderSelectedForBatch,
	parentDir,
	parseLineRange,
	refBadges,
	relativeTime,
	relativeTimeText,
	splitRemoteBranch,
} from './log';
import type { BranchEntry, CommitEntry, CommitFileEntry, CommitRefs } from '#lib/services/git';

function commit(partial: Partial<CommitEntry> = {}): CommitEntry {
	return {
		id: 'abc',
		shortId: 'abc',
		author: 'Ada',
		email: 'ada@example.com',
		authorTimestamp: 1_700_000_000,
		committerName: 'Ada',
		committerEmail: 'ada@example.com',
		committerTimestamp: 1_700_000_000,
		subject: 'subject',
		body: '',
		parents: [],
		displayParents: [],
		refs: {
			head: false,
			headBranch: null,
			localBranches: [],
			remoteBranches: [],
			tags: [],
		},
		...partial,
	};
}

function file(partial: Partial<CommitFileEntry> = {}): CommitFileEntry {
	return {
		path: 'src/a.ts',
		status: 'M',
		renamedFrom: null,
		additions: 1,
		deletions: 0,
		binary: false,
		...partial,
	};
}

function branch(partial: Partial<BranchEntry> = {}): BranchEntry {
	return {
		name: 'main',
		current: false,
		remote: false,
		upstream: null,
		upstreamGone: false,
		ahead: 0,
		behind: 0,
		commit: 'abc',
		timestamp: 0,
		subject: '',
		...partial,
	};
}

describe('log document keys and queries', () => {
	it('main log keys are singleton, file history keys isolate connection and path', () => {
		expect(logDocId('main', '/a')).toBe('main');
		expect(logDocId('main', '/b')).toBe('main');
		expect(logDocId('file', '/a', 'src/x.ts')).not.toBe(logDocId('file', '/b', 'src/x.ts'));
		expect(logDocId('file', '/a', 'src/x.ts')).not.toBe(logDocId('file', '/a', 'src/y.ts'));
	});

	it('uses the backend page bound and a bounded deep-history cap', () => {
		expect(LOG_PAGE_SIZE).toBe(200);
		expect(LOG_MAX_ROWS).toBe(10_000);
	});

	it('maps multi-value filter fields onto the typed commit query and omits blanks', () => {
		const query = buildLogQuery(
			{
				...DEFAULT_LOG_FILTERS,
				search: ' fix ',
				authors: ['ada', 'grace', ' ada '],
				branches: ['main', 'release/1', ''],
				branchScope: 'local',
				sinceDays: 7,
				path: 'src/app.ts',
				firstParent: true,
			},
			100,
			50,
			'deadbeef',
		);
		expect(query).toEqual({
			limit: 50,
			offset: 100,
			search: 'fix',
			authors: ['ada', 'grace'],
			branches: ['main', 'release/1'],
			branchScope: undefined,
			sinceDays: 7,
			paths: ['src/app.ts'],
			firstParent: true,
			pin: 'deadbeef',
		});
	});

	it('applies branch scope only when no explicit branch is chosen', () => {
		expect(
			buildLogQuery({ ...DEFAULT_LOG_FILTERS, branchScope: 'remote' }, 0).branchScope,
		).toBe('remote');
		expect(
			buildLogQuery(
				{ ...DEFAULT_LOG_FILTERS, branches: ['origin/main'], branchScope: 'remote' },
				0,
			).branchScope,
		).toBeUndefined();
	});

	it('reports whether any filter narrows the list', () => {
		expect(hasActiveFilters(DEFAULT_LOG_FILTERS)).toBe(false);
		expect(hasActiveFilters({ ...DEFAULT_LOG_FILTERS, authors: ['ada'] })).toBe(true);
		expect(hasActiveFilters({ ...DEFAULT_LOG_FILTERS, branches: ['main'] })).toBe(true);
		expect(hasActiveFilters({ ...DEFAULT_LOG_FILTERS, firstParent: true })).toBe(true);
		expect(hasActiveFilters({ ...DEFAULT_LOG_FILTERS, search: 'x' })).toBe(true);
	});

	it('file history query keeps path and line range but drops main-log filters', () => {
		expect(buildFileHistoryQuery('src/a.ts', 100, 50, 10, 20)).toEqual({
			limit: 50,
			offset: 100,
			file: 'src/a.ts',
			lineStart: 10,
			lineEnd: 20,
		});
		expect(buildFileHistoryQuery('src/a.ts', 0).lineStart).toBeUndefined();
	});

	it('parses single line and range forms and rejects malformed input', () => {
		expect(parseLineRange('12')).toEqual({ start: 12, end: 12 });
		expect(parseLineRange(' 3-9 ')).toEqual({ start: 3, end: 9 });
		expect(parseLineRange('3:9')).toEqual({ start: 3, end: 9 });
		expect(parseLineRange('')).toBeNull();
		expect(parseLineRange('0-4')).toBeNull();
		expect(parseLineRange('9-3')).toBeNull();
		expect(parseLineRange('abc')).toBeNull();
	});
});

describe('log view helpers', () => {
	it('builds typed ref badges and skips the duplicated current branch', () => {
		const refs: CommitRefs = {
			head: true,
			headBranch: 'main',
			localBranches: ['main', 'feature/x'],
			remoteBranches: ['origin/main'],
			tags: ['v1'],
		};
		expect(refBadges(refs)).toEqual([
			{ kind: 'head', label: 'HEAD -> main' },
			{ kind: 'local', label: 'feature/x' },
			{ kind: 'remote', label: 'origin/main' },
			{ kind: 'tag', label: 'v1' },
		]);
	});

	it('resolves typed revisions against hashes, HEAD, branches and tags', () => {
		const row = commit({
			id: 'abcdef1234567890',
			shortId: 'abcdef1',
			refs: {
				head: true,
				headBranch: 'main',
				localBranches: ['main', 'feature/x'],
				remoteBranches: ['origin/main'],
				tags: ['v1'],
			},
		});
		expect(matchesRevision(row, 'abcdef1')).toBe(true);
		expect(matchesRevision(row, 'abcdef')).toBe(true);
		expect(matchesRevision(row, 'HEAD')).toBe(true);
		expect(matchesRevision(row, 'main')).toBe(true);
		expect(matchesRevision(row, 'feature/x')).toBe(true);
		expect(matchesRevision(row, 'origin/main')).toBe(true);
		expect(matchesRevision(row, 'v1')).toBe(true);
		expect(matchesRevision(row, 'other')).toBe(false);
		expect(matchesRevision(row, '')).toBe(false);
	});

	it('splits remote-tracking branch names', () => {
		expect(splitRemoteBranch('origin/feature/x')).toEqual({
			remote: 'origin',
			branch: 'feature/x',
		});
		expect(splitRemoteBranch('main')).toBeNull();
	});

	it('groups refs by recency without duplicating local branches', () => {
		const refs = {
			branches: [
				branch({ name: 'main', current: true }),
				branch({ name: 'feat/x' }),
				branch({ name: 'origin/main', remote: true }),
			],
			recentBranches: ['main', 'origin/main', 'missing'],
			tags: [{ name: 'v1' }],
		};
		const groups = branchGroups(refs);
		expect(groups.recent.map((item) => item.name)).toEqual(['main']);
		expect(groups.local.map((item) => item.name)).toEqual(['feat/x']);
		expect(groups.remote.map((item) => item.name)).toEqual(['origin/main']);
		expect(groups.tags.map((item) => item.name)).toEqual(['v1']);
	});

	it('builds a slash tree and flattens collapsed directories', () => {
		const rows = [
			{ name: 'feature/x' },
			{ name: 'feature/y' },
			{ name: 'main' },
		];
		const tree = buildRefTree(rows);
		expect(tree.map((node) => node.name)).toEqual(['feature', 'main']);
		const all = flattenRefTree(tree, new Set());
		expect(all.map((row) => `${row.depth}:${row.label}`)).toEqual([
			'0:feature',
			'1:x',
			'1:y',
			'0:main',
		]);
		const collapsed = flattenRefTree(tree, new Set(['feature']));
		expect(collapsed.map((row) => `${row.depth}:${row.label}`)).toEqual(['0:feature', '0:main']);
		const rootWithRow = buildRefTree([{ name: 'main' }]);
		expect(flattenRefTree(rootWithRow, new Set())[0]?.row?.name).toBe('main');
	});

	it('orders batches by timeline direction', () => {
		const list = ['c3', 'c2', 'c1'];
		expect(orderSelectedForBatch(['c1', 'c3'], list, 'cherry-pick')).toEqual(['c1', 'c3']);
		expect(orderSelectedForBatch(['c1', 'c3'], list, 'revert')).toEqual(['c3', 'c1']);
		expect(orderSelectedForBatch(['missing'], list, 'revert')).toEqual([]);
	});

	it('merges multi-selected commit files by path and sums line counts', () => {
		const cache = new Map<string, CommitFileEntry[]>([
			['a', [file({ path: 'src/a.ts', additions: 2, deletions: 1 }), file({ path: 'src/b.ts' })]],
			['b', [file({ path: 'src/a.ts', additions: 3, deletions: 4 })]],
		]);
		const merged = mergeCommitFiles(['a', 'b'], cache);
		expect(merged.map((row) => row.path)).toEqual(['src/a.ts', 'src/b.ts']);
		expect(merged[0]).toMatchObject({ additions: 5, deletions: 5 });
		expect(mergeCommitFiles(['a'], cache)).toHaveLength(2);
	});

	it('groups detail files by directory and reports parent directories', () => {
		expect(parentDir('src/a/b.ts')).toBe('src/a');
		expect(parentDir('root.ts')).toBe('');
		const groups = groupFilesByDir([
			file({ path: 'src/a.ts' }),
			file({ path: 'src/b.ts' }),
			file({ path: 'docs/readme.md' }),
		]);
		expect(groups.map((group) => [group.dir, group.files.length])).toEqual([
			['src', 2],
			['docs', 1],
		]);
	});

	it('detects committer differences and coarse relative times', () => {
		expect(committedByOther(commit())).toBe(false);
		expect(
			committedByOther(commit({ committerEmail: 'bot@example.com', committerName: 'Bot' })),
		).toBe(true);
		expect(relativeTime(1_700_000_000, 1_700_000_000_000)).toEqual({ value: 0, unit: 'second' });
		expect(relativeTime(1_700_000_000 - 3600, 1_700_000_000_000)).toEqual({
			value: 1,
			unit: 'hour',
		});
		expect(relativeTimeText(1_700_000_000 - 3600, 1_700_000_000_000, 'en')).toContain('hour');
	});

	it('derives stable author color slots', () => {
		expect(authorSlot('ada@example.com')).toBe(authorSlot('ada@example.com'));
		expect(authorSlot('ada@example.com')).toBeGreaterThanOrEqual(0);
		expect(authorSlot('ada@example.com')).toBeLessThan(5);
	});
});
