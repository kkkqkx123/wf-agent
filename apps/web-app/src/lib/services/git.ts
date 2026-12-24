import { client, directoryHeaders } from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import { gitHunksToDiffFile } from '#lib/types/diff';
import type { DiffFile } from '#lib/types/diff';

export interface RepoMeta {
	name: string;
	root: string;
	branch: string;
	upstream: string | null;
	ahead: number;
	behind: number;
	head: string;
	bare: boolean;
	mergeHead: boolean;
	rebaseHead: boolean;
	cherryPickHead: boolean;
}

export interface GitFile {
	path: string;
	staged: string;
	unstaged: string;
	kind: string;
	renamedFrom: string | null;
}

interface DiffHunk {
	header: string;
	lines: string[];
}

interface DiffFileWire {
	path: string;
	kind?: string;
	hunks: DiffHunk[];
	additions: number;
	deletions: number;
	binary?: boolean;
	truncated?: boolean;
}

function wireToDiffFile(f: DiffFileWire): DiffFile {
	const base = gitHunksToDiffFile(f.path, f.hunks, f.additions, f.deletions);
	return {
		...base,
		kind: typeof f.kind === 'string' && f.kind ? f.kind : base.kind,
		binary: Boolean(f.binary),
		truncated: Boolean(f.truncated) || base.truncated,
	};
}

export interface CommitEntry {
	id: string;
	shortId: string;
	author: string;
	email: string;
	timestamp: number;
	subject: string;
	body: string;
	parents: string[];
	refs: string[];
}

export interface BranchEntry {
	name: string;
	current: boolean;
	upstream: string | null;
	ahead: number;
	behind: number;
	commit: string;
	subject: string;
}

export interface StashEntry {
	index: number;
	name: string;
	message: string;
}

export interface CommitFileEntry {
	path: string;
	status: string;
	renamedFrom: string | null;
}

export interface RemoteEntry {
	name: string;
	url: string;
	branches: string[];
}

export interface TagEntry {
	name: string;
	commit: string;
	message: string;
}

export interface SubmoduleEntry {
	path: string;
	commit: string;
	status: string;
}

export interface WorktreeEntry {
	path: string;
	branch: string;
	commit: string;
	bare: boolean;
}

export interface ReflogEntry {
	id: string;
	shortId: string;
	selector: string;
	message: string;
	timestamp: number;
}

export interface RegistryEntry {
	id: string;
	danger: string;
	params: string[];
	available: boolean;
	reason: string | null;
	needsConfirm: boolean;
}

export interface Fingerprint {
	statusHash: string;
	head: string;
	branchSummary: string;
}

export async function getMeta(directory?: string): Promise<RepoMeta> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/meta', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git meta') as Record<string, unknown>;
	return {
		name: String(v.name ?? ''),
		root: String(v.root ?? ''),
		branch: String(v.branch ?? ''),
		upstream: (v.upstream as string | null) ?? null,
		ahead: Number(v.ahead ?? 0),
		behind: Number(v.behind ?? 0),
		head: String(v.head ?? ''),
		bare: Boolean(v.bare ?? false),
		mergeHead: Boolean(v.merge_head ?? false),
		rebaseHead: Boolean(v.rebase_head ?? false),
		cherryPickHead: Boolean(v.cherry_pick_head ?? false),
	};
}

export interface StatusCounts {
	branch: string;
	staged: number;
	unstaged: number;
	untracked: number;
	conflicted: number;
}

export async function getStatus(directory?: string): Promise<StatusCounts> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/status', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git status') as Record<string, unknown>;
	return {
		branch: String(v.branch ?? ''),
		staged: Number(v.staged ?? 0),
		unstaged: Number(v.unstaged ?? 0),
		untracked: Number(v.untracked ?? 0),
		conflicted: Number(v.conflicted ?? 0),
	};
}

export async function listFiles(directory?: string): Promise<GitFile[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/files', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git files') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map((f) => ({
		path: String(f.path ?? ''),
		staged: String(f.staged ?? ''),
		unstaged: String(f.unstaged ?? ''),
		kind: String(f.kind ?? ''),
		renamedFrom: (f.renamed_from as string | null) ?? null,
	}));
}

export interface BlameLine {
	commit: string;
	shortCommit: string;
	author: string;
	timestamp: number;
	lineNo: number;
	content: string;
}

export async function getBlame(
	path: string,
	rev?: string,
	directory?: string,
): Promise<BlameLine[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/blame', {
			params: { query: { path, rev } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git blame') as Array<Record<string, unknown>>;
	if (!Array.isArray(rows)) return [];
	return rows.map((row) => ({
		commit: String(row.commit ?? ''),
		shortCommit: String(row.short_commit ?? row.shortCommit ?? ''),
		author: String(row.author ?? ''),
		timestamp: Number(row.timestamp ?? 0),
		lineNo: Number(row.line_no ?? row.lineNo ?? 0),
		content: String(row.content ?? ''),
	}));
}

export async function getDiff(path?: string, directory?: string): Promise<DiffFile[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/diff', {
			params: { query: { path } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git diff') as DiffFileWire[];
	return (Array.isArray(rows) ? rows : []).map(wireToDiffFile);
}

export async function getStagedDiff(path?: string, directory?: string): Promise<DiffFile[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/diff/staged', {
			params: { query: { path } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git staged diff') as DiffFileWire[];
	return (Array.isArray(rows) ? rows : []).map(wireToDiffFile);
}

export async function listCommits(
	params?: {
		limit?: number;
		offset?: number;
		branch?: string;
	},
	directory?: string,
): Promise<CommitEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/commits', {
			params: {
				query: {
					limit: params?.limit,
					offset: params?.offset,
					branch: params?.branch,
				},
			},
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git commits') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map((c) => ({
		id: String(c.id ?? ''),
		shortId: String(c.short_id ?? String(c.id ?? '').slice(0, 7)),
		author: String(c.author ?? ''),
		email: String(c.email ?? ''),
		timestamp: Number(c.timestamp ?? 0),
		subject: String(c.subject ?? ''),
		body: String(c.body ?? ''),
		parents: (c.parents as string[]) ?? [],
		refs: (c.refs as string[]) ?? [],
	}));
}

export async function listBranches(directory?: string): Promise<BranchEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/branches', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git branches') as BranchEntry[];
	return Array.isArray(rows) ? rows : [];
}

export async function listStash(directory?: string): Promise<StashEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/stash', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git stash') as StashEntry[];
	return Array.isArray(rows) ? rows : [];
}

export async function getCommitFiles(
	commit: string,
	directory?: string,
): Promise<CommitFileEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/commits/files', {
			params: { query: { commit } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git commit files') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map((f) => ({
		path: String(f.path ?? ''),
		status: String(f.status ?? ''),
		renamedFrom: (f.renamed_from as string | null) ?? null,
	}));
}

export async function getDiffRange(
	from: string,
	to: string,
	path?: string,
	directory?: string,
): Promise<DiffFile[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/diff/range', {
			params: { query: { from, to, path } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git diff range') as DiffFileWire[];
	return (Array.isArray(rows) ? rows : []).map(wireToDiffFile);
}

/** Full file content at one revision. Backs the diff-tab original side:
 * unstaged tabs read HEAD, staged tabs read HEAD and the index alias,
 * commit tabs read the parent commit. */
export interface GitFileView {
	path: string;
	rev: string;
	content: string;
	size: number;
	truncated: boolean;
	is_binary: boolean;
	exists: boolean;
}

export async function getGitFile(
	path: string,
	rev?: string,
	directory?: string,
): Promise<GitFileView> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/file', {
			params: { query: { path, rev } },
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, 'Git file') as Record<string, unknown>;
	return {
		path: String(v.path ?? path),
		rev: String(v.rev ?? rev ?? 'HEAD'),
		content: typeof v.content === 'string' ? v.content : '',
		size: Number(v.size ?? 0),
		truncated: Boolean(v.truncated),
		is_binary: Boolean(v.is_binary),
		exists: v.exists === undefined ? true : Boolean(v.exists),
	};
}

export async function listRemotes(directory?: string): Promise<RemoteEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/remotes', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git remotes') as RemoteEntry[];
	return Array.isArray(rows) ? rows : [];
}

export async function listTags(directory?: string): Promise<TagEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/tags', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git tags') as TagEntry[];
	return Array.isArray(rows) ? rows : [];
}

/** Linked worktrees of the user repository, read-only. */
export async function listWorktrees(directory?: string): Promise<WorktreeEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/worktrees', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git worktrees') as WorktreeEntry[];
	return Array.isArray(rows) ? rows : [];
}

/** Nested submodule states of the user repository, read-only. */
export async function listSubmodules(directory?: string): Promise<SubmoduleEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/submodules', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git submodules') as SubmoduleEntry[];
	return Array.isArray(rows) ? rows : [];
}

/** Reflog entries of the user repository. */
export async function listReflog(directory?: string): Promise<ReflogEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/reflog', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git reflog') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map((r) => ({
		id: String(r.id ?? ''),
		shortId: String(r.short_id ?? String(r.id ?? '').slice(0, 7)),
		selector: String(r.selector ?? ''),
		message: String(r.message ?? ''),
		timestamp: Number(r.timestamp ?? 0),
	}));
}

export async function getRegistry(directory?: string): Promise<RegistryEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/registry', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git registry') as Array<Record<string, unknown>>;
	if (!Array.isArray(rows)) return [];
	return rows.map((row) => ({
		id: String(row.id ?? ''),
		danger: String(row.danger ?? ''),
		params: Array.isArray(row.params) ? (row.params as string[]) : [],
		available: Boolean(row.available),
		reason: (row.reason as string | null) ?? null,
		needsConfirm: Boolean(row.needs_confirm ?? row.needsConfirm),
	}));
}

export async function getFingerprint(directory?: string): Promise<Fingerprint> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/fingerprint', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git fingerprint') as Record<string, unknown>;
	return {
		statusHash: String(v.status_hash ?? ''),
		head: String(v.head ?? ''),
		branchSummary: String(v.branch_summary ?? ''),
	};
}

export async function runAction(
	action: string,
	params: Record<string, string>,
	confirm?: string,
	directory?: string,
	options?: { progressKey?: string },
): Promise<{ message: string; echo: string; directory?: string }> {
	const bodyParams: Record<string, string> = { ...params };
	if (options?.progressKey) {
		bodyParams.progress_key = options.progressKey;
	}
	const body = { action, params: bodyParams, confirm };
	const data = await call<{ message?: string; echo?: string; directory?: string }>(
		client.POST('/api/v1/git/action', {
			body,
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, `Git action ${action}`);
	return { message: v.message ?? '', echo: v.echo ?? '', directory: v.directory };
}
