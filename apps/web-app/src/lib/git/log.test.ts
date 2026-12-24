import { describe, expect, it } from 'vitest';
import {
	buildFileHistoryQuery,
	buildLogQuery,
	committedByOther,
	DEFAULT_LOG_FILTERS,
	logDocId,
	orderSelectedForBatch,
	parseLineRange,
	refBadges,
	relativeTime,
} from './log';
import type { CommitEntry, CommitRefs } from '#lib/services/git';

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

describe('log document keys and queries', () => {
	it('main log keys are singleton, file history keys isolate connection and path', () => {
		expect(logDocId('main', '/a')).toBe('main');
		expect(logDocId('main', '/b')).toBe('main');
		expect(logDocId('file', '/a', 'src/x.ts')).not.toBe(logDocId('file', '/b', 'src/x.ts'));
		expect(logDocId('file', '/a', 'src/x.ts')).not.toBe(logDocId('file', '/a', 'src/y.ts'));
	});

	it('maps filter fields onto the typed commit query and omits blanks', () => {
		const query = buildLogQuery(
			{
				...DEFAULT_LOG_FILTERS,
				search: ' fix ',
				author: 'ada',
				branch: 'main',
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
			authors: ['ada'],
			branches: ['main'],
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
			buildLogQuery({ ...DEFAULT_LOG_FILTERS, branch: 'origin/main', branchScope: 'remote' }, 0)
				.branchScope,
		).toBeUndefined();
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

	it('orders batches by timeline direction', () => {
		const list = ['c3', 'c2', 'c1'];
		expect(orderSelectedForBatch(['c1', 'c3'], list, 'cherry-pick')).toEqual(['c1', 'c3']);
		expect(orderSelectedForBatch(['c1', 'c3'], list, 'revert')).toEqual(['c3', 'c1']);
		expect(orderSelectedForBatch(['missing'], list, 'revert')).toEqual([]);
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
		expect(relativeTime(1_700_000_000 - 90, 1_700_000_000_000)).toEqual({
			value: 1,
			unit: 'minute',
		});
	});
});
