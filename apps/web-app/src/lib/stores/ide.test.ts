import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
	BranchEntry,
	CommitEntry,
	CommitFileEntry,
	FileListView,
	GitFile,
	RepoMeta,
	StatusCounts,
} from '#lib/services/git';

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (value: T) => void;
	reject: (error: unknown) => void;
}

function deferred<T>(): Deferred<T> {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

const fileReqs: Array<{ directory?: string; request: Deferred<FileListView> }> = [];
const metaReqs: Array<{ directory?: string; request: Deferred<RepoMeta> }> = [];
const statusReqs: Array<{ directory?: string; request: Deferred<StatusCounts> }> = [];
const branchReqs: Array<{ directory?: string; request: Deferred<BranchEntry[]> }> = [];
const commitReqs: Array<{
	directory?: string;
	params?: { limit?: number; offset?: number };
	request: Deferred<CommitEntry[]>;
}> = [];
const commitFileReqs: Array<{ commit: string; request: Deferred<CommitFileEntry[]> }> = [];

vi.mock('#lib/services/git', () => ({
	listFiles: vi.fn((directory?: string) => {
		const request = deferred<FileListView>();
		fileReqs.push({ directory, request });
		return request.promise;
	}),
	getMeta: vi.fn((directory?: string) => {
		const request = deferred<RepoMeta>();
		metaReqs.push({ directory, request });
		return request.promise;
	}),
	getStatus: vi.fn((directory?: string) => {
		const request = deferred<StatusCounts>();
		statusReqs.push({ directory, request });
		return request.promise;
	}),
	listBranches: vi.fn((directory?: string) => {
		const request = deferred<BranchEntry[]>();
		branchReqs.push({ directory, request });
		return request.promise;
	}),
	listCommits: vi.fn(
		(params?: { limit?: number; offset?: number }, directory?: string) => {
			const request = deferred<CommitEntry[]>();
			commitReqs.push({ directory, params, request });
			return request.promise;
		},
	),
	getCommitFiles: vi.fn((commit: string) => {
		const request = deferred<CommitFileEntry[]>();
		commitFileReqs.push({ commit, request });
		return request.promise;
	}),
}));

vi.mock('#lib/services/fs', () => ({
	listFs: vi.fn(async () => []),
	readFsFile: vi.fn(async () => ({ content: '', hash: null })),
	writeFsFile: vi.fn(async () => ({ hash: 'h1' })),
	languageForPath: vi.fn(() => 'plaintext'),
}));

vi.mock('#lib/ide/editor-models', () => ({
	releaseFileModel: vi.fn(),
	retargetFileModel: vi.fn(),
}));

vi.mock('#lib/api/workspace', () => ({
	directoryNamespace: vi.fn(() => ''),
	readBackgroundConnections: vi.fn(() => []),
	resolveDirectory: vi.fn(() => '/main'),
}));

vi.mock('#lib/stores/git.svelte', () => ({
	git: {
		subscribeDirectory: vi.fn(() => () => {}),
	},
}));

vi.mock('#lib/stores/toast.svelte', () => ({
	toasts: { warning: vi.fn(), error: vi.fn(), success: vi.fn(), info: vi.fn() },
}));

vi.mock('#lib/i18n', () => ({
	t: (key: string) => key,
}));

import { IdeStore } from './ide.svelte';
import { listFiles } from '#lib/services/git';

function metaFor(branch: string): RepoMeta {
	return {
		name: 'repo',
		root: `/root-${branch}`,
		gitCommonDir: `/root-${branch}/.git`,
		branch,
		upstream: null,
		ahead: 0,
		behind: 0,
		head: `head-${branch}`,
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
	};
}

function countsFor(): StatusCounts {
	return {
		branch: '',
		upstream: null,
		ahead: 0,
		behind: 0,
		staged: 1,
		unstaged: 0,
		untracked: 0,
		conflicted: 0,
		operation: { state: 'none', rebaseCurrent: null, rebaseTotal: null, messageDraft: null },
		unresolvedConflicts: [],
		conflictScanSkipped: [],
	};
}

function fileFor(path: string): GitFile {
	return { path, staged: 'M', unstaged: ' ', renamedFrom: null };
}

function commitFor(id: string): CommitEntry {
	return {
		id,
		shortId: id.slice(0, 7),
		author: 'A',
		email: 'a@example.com',
		authorTimestamp: 1,
		committerName: 'A',
		committerEmail: 'a@example.com',
		committerTimestamp: 1,
		subject: `commit ${id}`,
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
	};
}

/** Resolve the i-th core fetch round (files/meta/status issued together). */
function resolveRound(
	index: number,
	files: GitFile[],
	meta: RepoMeta,
): void {
	fileReqs[index]!.request.resolve({ files, nestedRoots: [] });
	metaReqs[index]!.request.resolve(meta);
	statusReqs[index]!.request.resolve(countsFor());
}

async function flushMicrotasks(): Promise<void> {
	for (let i = 0; i < 10; i += 1) await Promise.resolve();
}

describe('IdeStore git snapshots', () => {
	beforeEach(() => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		fileReqs.length = 0;
		metaReqs.length = 0;
		statusReqs.length = 0;
		branchReqs.length = 0;
		commitReqs.length = 0;
		commitFileReqs.length = 0;
		vi.mocked(listFiles).mockClear();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('coalesces a burst of invalidations into one fetch round', async () => {
		const store = new IdeStore();
		const first = store.ensureGitSnapshot('/a');
		resolveRound(0, [fileFor('x.rs')], metaFor('main'));
		const shard = await first;
		expect(shard.loaded).toBe(true);
		expect(shard.version).toBe(1);

		store.invalidateGit('/a', ['x.rs']);
		store.invalidateGit('/a', ['x.rs']);
		store.invalidateGit('/a', ['y.rs']);
		expect(fileReqs).toHaveLength(1);

		await vi.advanceTimersByTimeAsync(250);
		expect(fileReqs).toHaveLength(2);
		resolveRound(1, [fileFor('x.rs'), fileFor('y.rs')], metaFor('main'));
		await flushMicrotasks();

		const settled = store.gitShard('/a');
		expect(settled.version).toBe(2);
		expect(settled.files?.map((f) => f.path)).toEqual(['x.rs', 'y.rs']);
		expect(settled.changedPaths).toEqual(['x.rs', 'y.rs']);
	});

	it('discards a round that spans an invalidation and re-reads', async () => {
		const store = new IdeStore();
		const pending = store.ensureGitSnapshot('/a');
		expect(fileReqs).toHaveLength(1);

		store.invalidateGit('/a', ['y.rs']);
		resolveRound(0, [fileFor('old.rs')], metaFor('main'));
		await flushMicrotasks();
		// The stale round was voided and a fresh round issued immediately.
		expect(fileReqs).toHaveLength(2);

		resolveRound(1, [fileFor('y.rs')], metaFor('main'));
		const shard = await pending;
		expect(shard.files?.map((f) => f.path)).toEqual(['y.rs']);

		// The coalescing timer from the same invalidation must not fetch again.
		await vi.advanceTimersByTimeAsync(250);
		expect(fileReqs).toHaveLength(2);
	});

	it('keeps connections isolated across overlapping rounds', async () => {
		const store = new IdeStore();
		const a = store.ensureGitSnapshot('/a');
		const b = store.ensureGitSnapshot('/b');
		expect(fileReqs.map((r) => r.directory)).toEqual(['/a', '/b']);

		// Resolve B first; A must still publish its own rows afterwards.
		fileReqs[1]!.request.resolve({ files: [fileFor('b.rs')], nestedRoots: [] });
		metaReqs[1]!.request.resolve(metaFor('b-branch'));
		statusReqs[1]!.request.resolve(countsFor());
		fileReqs[0]!.request.resolve({ files: [fileFor('a.rs')], nestedRoots: [] });
		metaReqs[0]!.request.resolve(metaFor('a-branch'));
		statusReqs[0]!.request.resolve(countsFor());

		expect((await a).files?.map((f) => f.path)).toEqual(['a.rs']);
		expect((await b).files?.map((f) => f.path)).toEqual(['b.rs']);
		expect(store.gitMetaFor('/a')?.branch).toBe('a-branch');
		expect(store.gitMetaFor('/b')?.branch).toBe('b-branch');

		// Invalidating A refetches only A's shard.
		store.invalidateGit('/a', ['a.rs']);
		await vi.advanceTimersByTimeAsync(250);
		expect(fileReqs.map((r) => r.directory)).toEqual(['/a', '/b', '/a']);
		resolveRound(2, [fileFor('a2.rs')], metaFor('a-branch'));
		await flushMicrotasks();
		expect(store.gitShard('/a').files?.map((f) => f.path)).toEqual(['a2.rs']);
		expect(store.gitShard('/b').files?.map((f) => f.path)).toEqual(['b.rs']);
		expect(store.gitShard('/b').version).toBe(1);
	});

	it('resets history pagination and the commit-file cache on invalidation', async () => {
		const store = new IdeStore();
		const core = store.ensureGitSnapshot('/a');
		resolveRound(0, [], metaFor('main'));
		await core;

		const history = store.ensureGitHistory('/a');
		branchReqs[0]!.request.resolve([]);
		commitReqs[0]!.request.resolve([commitFor('c1')]);
		await history;
		expect(store.gitShard('/a').history.commits.map((c) => c.id)).toEqual(['c1']);

		const files = store.gitCommitFiles('/a', 'c1');
		commitFileReqs[0]!.request.resolve([
			{ path: 'x.rs', status: 'M', renamedFrom: null, additions: null, deletions: null, binary: false },
		]);
		await files;
		expect(store.gitShard('/a').history.filesByCommit.c1).toHaveLength(1);

		store.invalidateGit('/a');
		await vi.advanceTimersByTimeAsync(250);
		resolveRound(1, [], metaFor('main'));
		await flushMicrotasks();

		const reloaded = store.ensureGitHistory('/a');
		expect(commitReqs).toHaveLength(2);
		branchReqs[1]!.request.resolve([]);
		commitReqs[1]!.request.resolve([commitFor('c2')]);
		await reloaded;
		const settled = store.gitShard('/a').history;
		expect(settled.commits.map((c) => c.id)).toEqual(['c2']);
		expect(settled.filesByCommit).toEqual({});
	});

	it('forced refresh joins the in-flight round and then re-reads', async () => {
		const store = new IdeStore();
		const first = store.ensureGitSnapshot('/a');
		const forced = store.refreshGit('/a');
		await flushMicrotasks();
		expect(fileReqs).toHaveLength(1);

		resolveRound(0, [fileFor('old.rs')], metaFor('main'));
		await flushMicrotasks();
		expect(fileReqs).toHaveLength(2);

		resolveRound(1, [fileFor('new.rs')], metaFor('main'));
		await forced;
		// The joining caller keeps the first round's snapshot; the forced
		// re-read is what the shard publishes last.
		expect((await first).files?.map((f) => f.path)).toEqual(['old.rs']);
		expect(store.gitShard('/a').files?.map((f) => f.path)).toEqual(['new.rs']);
	});
});
