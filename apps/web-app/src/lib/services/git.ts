import {
	API_BASE_URL,
	client,
	directoryHeaders,
	resolveApiKey,
	resolveDirectory,
} from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import { gitHunksToDiffFile } from '#lib/types/diff';
import type { DiffFile } from '#lib/types/diff';

export interface OperationInfo {
	state: string;
	rebaseCurrent: number | null;
	rebaseTotal: number | null;
	messageDraft: string | null;
}

function toOperationInfo(raw: Record<string, unknown> | undefined): OperationInfo {
	return {
		state: String(raw?.state ?? 'none'),
		rebaseCurrent:
			raw?.rebase_current === null || raw?.rebase_current === undefined
				? null
				: Number(raw.rebase_current),
		rebaseTotal:
			raw?.rebase_total === null || raw?.rebase_total === undefined
				? null
				: Number(raw.rebase_total),
		messageDraft: (raw?.message_draft as string | null) ?? null,
	};
}

export interface RiskItem {
	kind: string;
	key: string;
	value: string;
}

export interface GitTrustView {
	state: string;
	fingerprint: string;
	approvedFingerprint: string | null;
	ignored: boolean;
	items: RiskItem[];
}

function toRiskItem(row: Record<string, unknown>): RiskItem {
	return {
		kind: String(row.kind ?? ''),
		key: String(row.key ?? ''),
		value: String(row.value ?? ''),
	};
}

export function toTrustView(raw: unknown): GitTrustView {
	const v = (raw ?? {}) as Record<string, unknown>;
	const items = (v.items as Array<Record<string, unknown>> | undefined) ?? [];
	return {
		state: String(v.state ?? 'trusted'),
		fingerprint: String(v.fingerprint ?? ''),
		approvedFingerprint: (v.approved_fingerprint as string | null) ?? null,
		ignored: Boolean(v.ignored ?? false),
		items: Array.isArray(items) ? items.map(toRiskItem) : [],
	};
}

export interface RepoMeta {
	name: string;
	root: string;
	gitCommonDir: string;
	branch: string;
	upstream: string | null;
	ahead: number;
	behind: number;
	head: string;
	bare: boolean;
	operation: OperationInfo;
	userEmail: string | null;
	upstreamRewritten: boolean;
	trust: GitTrustView;
}

export interface GitFile {
	path: string;
	staged: string;
	unstaged: string;
	renamedFrom: string | null;
}

export interface FileListView {
	files: GitFile[];
	nestedRoots: string[];
}

export interface LineCountEntry {
	path: string;
	stagedAdditions: number | null;
	stagedDeletions: number | null;
	unstagedAdditions: number | null;
	unstagedDeletions: number | null;
	binary: boolean;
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

export interface CommitRefs {
	head: boolean;
	headBranch: string | null;
	localBranches: string[];
	remoteBranches: string[];
	tags: string[];
}

export interface CommitEntry {
	id: string;
	shortId: string;
	author: string;
	email: string;
	authorTimestamp: number;
	committerName: string;
	committerEmail: string;
	committerTimestamp: number;
	subject: string;
	body: string;
	parents: string[];
	displayParents: string[];
	refs: CommitRefs;
}

function toCommitRefs(raw: Record<string, unknown> | undefined): CommitRefs {
	const refs = (raw ?? {}) as Record<string, unknown>;
	return {
		head: Boolean(refs.head),
		headBranch: (refs.head_branch as string | null) ?? null,
		localBranches: (refs.local_branches as string[]) ?? [],
		remoteBranches: (refs.remote_branches as string[]) ?? [],
		tags: (refs.tags as string[]) ?? [],
	};
}

function toCommitEntry(c: Record<string, unknown>): CommitEntry {
	return {
		id: String(c.id ?? ''),
		shortId: String(c.short_id ?? String(c.id ?? '').slice(0, 7)),
		author: String(c.author ?? ''),
		email: String(c.email ?? ''),
		authorTimestamp: Number(c.author_timestamp ?? 0),
		committerName: String(c.committer_name ?? ''),
		committerEmail: String(c.committer_email ?? ''),
		committerTimestamp: Number(c.committer_timestamp ?? 0),
		subject: String(c.subject ?? ''),
		body: String(c.body ?? ''),
		parents: (c.parents as string[]) ?? [],
		displayParents: (c.display_parents as string[]) ?? (c.parents as string[]) ?? [],
		refs: toCommitRefs(c.refs as Record<string, unknown> | undefined),
	};
}

export interface BranchEntry {
	name: string;
	current: boolean;
	remote: boolean;
	upstream: string | null;
	upstreamGone: boolean;
	ahead: number;
	behind: number;
	commit: string;
	timestamp: number;
	subject: string;
}

export interface StashEntry {
	index: number;
	id: string;
	name: string;
	branch: string;
	timestamp: number;
	message: string;
}

export interface CommitFileEntry {
	path: string;
	status: string;
	renamedFrom: string | null;
	additions: number | null;
	deletions: number | null;
	binary: boolean;
}

export interface RemoteEntry {
	name: string;
	url: string;
	branches: string[];
}

export interface TagEntry {
	name: string;
	commit: string;
	timestamp: number;
	message: string;
}

export interface AuthorEntry {
	name: string;
	email: string;
	lastTimestamp: number;
}

export interface RefsSummary {
	branches: BranchEntry[];
	tags: TagEntry[];
	remotes: RemoteEntry[];
	stash: StashEntry[];
	worktrees: WorktreeEntry[];
	recentBranches: string[];
	recentAuthors: AuthorEntry[];
	myMessages: string[];
	messageTemplate: string | null;
	errors: Record<string, string>;
}

export interface DiscoverView {
	currentRoot: string | null;
	roots: string[];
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

function toBranchEntry(row: Record<string, unknown>): BranchEntry {
	return {
		name: String(row.name ?? ''),
		current: Boolean(row.current),
		remote: Boolean(row.remote),
		upstream: (row.upstream as string | null) ?? null,
		upstreamGone: Boolean(row.upstream_gone ?? row.upstreamGone),
		ahead: Number(row.ahead ?? 0),
		behind: Number(row.behind ?? 0),
		commit: String(row.commit ?? ''),
		timestamp: Number(row.timestamp ?? 0),
		subject: String(row.subject ?? ''),
	};
}

function toTagEntry(row: Record<string, unknown>): TagEntry {
	return {
		name: String(row.name ?? ''),
		commit: String(row.commit ?? ''),
		timestamp: Number(row.timestamp ?? 0),
		message: String(row.message ?? ''),
	};
}

function toStashEntry(row: Record<string, unknown>): StashEntry {
	return {
		index: Number(row.index ?? 0),
		id: String(row.id ?? ''),
		name: String(row.name ?? ''),
		branch: String(row.branch ?? ''),
		timestamp: Number(row.timestamp ?? 0),
		message: String(row.message ?? ''),
	};
}

function toRemoteEntry(row: Record<string, unknown>): RemoteEntry {
	return {
		name: String(row.name ?? ''),
		url: String(row.url ?? ''),
		branches: (row.branches as string[]) ?? [],
	};
}

function toWorktreeEntry(row: Record<string, unknown>): WorktreeEntry {
	return {
		path: String(row.path ?? ''),
		branch: String(row.branch ?? ''),
		commit: String(row.commit ?? ''),
		bare: Boolean(row.bare),
	};
}

export async function getMeta(directory?: string): Promise<RepoMeta> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/meta', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git meta') as Record<string, unknown>;
	return {
		name: String(v.name ?? ''),
		root: String(v.root ?? ''),
		gitCommonDir: String(v.git_common_dir ?? ''),
		branch: String(v.branch ?? ''),
		upstream: (v.upstream as string | null) ?? null,
		ahead: Number(v.ahead ?? 0),
		behind: Number(v.behind ?? 0),
		head: String(v.head ?? ''),
		bare: Boolean(v.bare ?? false),
		operation: toOperationInfo(v.operation as Record<string, unknown> | undefined),
		userEmail: (v.user_email as string | null) ?? null,
		upstreamRewritten: Boolean(v.upstream_rewritten ?? false),
		trust: toTrustView(v.trust),
	};
}

export interface StatusCounts {
	branch: string;
	upstream: string | null;
	ahead: number;
	behind: number;
	staged: number;
	unstaged: number;
	untracked: number;
	conflicted: number;
	operation: OperationInfo;
	unresolvedConflicts: string[];
	conflictScanSkipped: string[];
}

export async function getStatus(directory?: string): Promise<StatusCounts> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/status', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git status') as Record<string, unknown>;
	return {
		branch: String(v.branch ?? ''),
		upstream: (v.upstream as string | null) ?? null,
		ahead: Number(v.ahead ?? 0),
		behind: Number(v.behind ?? 0),
		staged: Number(v.staged ?? 0),
		unstaged: Number(v.unstaged ?? 0),
		untracked: Number(v.untracked ?? 0),
		conflicted: Number(v.conflicted ?? 0),
		operation: toOperationInfo(v.operation as Record<string, unknown> | undefined),
		unresolvedConflicts: (v.unresolved_conflicts as string[]) ?? [],
		conflictScanSkipped: (v.conflict_scan_skipped as string[]) ?? [],
	};
}

export async function listFiles(
	directory?: string,
	options?: { ignoreSubmodulesDirty?: boolean },
): Promise<FileListView> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/files', {
			params: { query: { ignore_submodules_dirty: options?.ignoreSubmodulesDirty } },
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, 'Git files') as Record<string, unknown>;
	const rows = (v.files as Array<Record<string, unknown>> | undefined) ?? [];
	return {
		files: (Array.isArray(rows) ? rows : []).map((f) => ({
			path: String(f.path ?? ''),
			staged: String(f.staged ?? ''),
			unstaged: String(f.unstaged ?? ''),
			renamedFrom: (f.renamed_from as string | null) ?? null,
		})),
		nestedRoots: (v.nested_roots as string[]) ?? [],
	};
}

export async function listIgnored(directory?: string): Promise<string[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/ignored', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git ignored') as string[];
	return Array.isArray(rows) ? rows : [];
}

export async function getLineCounts(directory?: string): Promise<LineCountEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/line-counts', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git line counts') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map((row) => ({
		path: String(row.path ?? ''),
		stagedAdditions:
			row.staged_additions === null || row.staged_additions === undefined
				? null
				: Number(row.staged_additions),
		stagedDeletions:
			row.staged_deletions === null || row.staged_deletions === undefined
				? null
				: Number(row.staged_deletions),
		unstagedAdditions:
			row.unstaged_additions === null || row.unstaged_additions === undefined
				? null
				: Number(row.unstaged_additions),
		unstagedDeletions:
			row.unstaged_deletions === null || row.unstaged_deletions === undefined
				? null
				: Number(row.unstaged_deletions),
		binary: Boolean(row.binary),
	}));
}

export interface BlameLine {
	commit: string;
	shortCommit: string;
	author: string;
	authorEmail: string;
	timestamp: number;
	summary: string;
	lineNo: number;
	content: string;
}

export async function getBlame(
	path: string,
	options?: { rev?: string; contents?: string },
	directory?: string,
): Promise<BlameLine[]> {
	const data = await call<unknown>(
		client.POST('/api/v1/git/blame', {
			body: { path, rev: options?.rev, contents: options?.contents },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git blame') as Array<Record<string, unknown>>;
	if (!Array.isArray(rows)) return [];
	return rows.map((row) => ({
		commit: String(row.commit ?? ''),
		shortCommit: String(row.short_commit ?? row.shortCommit ?? ''),
		author: String(row.author ?? ''),
		authorEmail: String(row.author_email ?? row.authorEmail ?? ''),
		timestamp: Number(row.timestamp ?? 0),
		summary: String(row.summary ?? ''),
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

/**
 * Ask the server for a commit message suggestion built from the current diff.
 * Empty string means silence: no model, no changes, timeout or request error.
 */
export async function suggestCommitMessage(directory?: string): Promise<string> {
	try {
		const key = resolveApiKey();
		const resolved = directory ?? resolveDirectory();
		const response = await fetch(`${API_BASE_URL}/api/v1/git/commit-message`, {
			method: 'POST',
			headers: {
				'Content-Type': 'application/json',
				...(key ? { 'x-api-key': key } : {}),
				...(resolved ? { 'x-wf-directory': resolved } : {}),
			},
			body: '{}',
		});
		if (!response.ok) return '';
		const envelope = (await response.json()) as {
			success?: boolean;
			data?: { text?: string | null };
		};
		const text = envelope.data?.text;
		return typeof text === 'string' ? text.trim() : '';
	} catch {
		return '';
	}
}

export interface CommitQueryParams {
	limit?: number;
	offset?: number;
	search?: string;
	authors?: string[];
	branches?: string[];
	branchScope?: 'all' | 'local' | 'remote';
	sinceDays?: number;
	paths?: string[];
	firstParent?: boolean;
	pin?: string;
	file?: string;
	lineStart?: number;
	lineEnd?: number;
}

export async function listCommits(
	params?: CommitQueryParams,
	directory?: string,
): Promise<CommitEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/commits', {
			params: {
				query: {
					limit: params?.limit,
					offset: params?.offset,
					search: params?.search,
					authors:
						params?.authors && params.authors.length > 0 ? params.authors.join('\n') : undefined,
					branches:
						params?.branches && params.branches.length > 0 ? params.branches.join('\n') : undefined,
					branch_scope: params?.branchScope,
					since_days: params?.sinceDays,
					paths: params?.paths && params.paths.length > 0 ? params.paths.join('\n') : undefined,
					first_parent: params?.firstParent,
					pin: params?.pin,
					file: params?.file,
					line_start: params?.lineStart,
					line_end: params?.lineEnd,
				},
			},
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git commits') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toCommitEntry);
}

export async function getPushPreview(
	remote?: string,
	branch?: string,
	directory?: string,
): Promise<CommitEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/push-preview', {
			params: { query: { remote, branch } },
			...directoryHeaders(directory),
		}),
	);
	const rows = requireData(data, 'Git push preview') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toCommitEntry);
}

export async function listBranches(directory?: string): Promise<BranchEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/branches', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git branches') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toBranchEntry);
}

export async function listStash(directory?: string): Promise<StashEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/stash', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git stash') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toStashEntry);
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
		additions: f.additions === null || f.additions === undefined ? null : Number(f.additions),
		deletions: f.deletions === null || f.deletions === undefined ? null : Number(f.deletions),
		binary: Boolean(f.binary),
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
	/** Base64 payload for small binary files (image diff), null otherwise. */
	content_base64: string | null;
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
		content_base64: typeof v.content_base64 === 'string' ? v.content_base64 : null,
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
	const rows = requireData(data, 'Git remotes') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toRemoteEntry);
}

export async function listTags(directory?: string): Promise<TagEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/tags', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git tags') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toTagEntry);
}

export async function getRefsSummary(directory?: string): Promise<RefsSummary> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/refs-summary', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git refs summary') as Record<string, unknown>;
	const branchRows = (v.branches as Array<Record<string, unknown>> | undefined) ?? [];
	const tagRows = (v.tags as Array<Record<string, unknown>> | undefined) ?? [];
	const remoteRows = (v.remotes as Array<Record<string, unknown>> | undefined) ?? [];
	const stashRows = (v.stash as Array<Record<string, unknown>> | undefined) ?? [];
	const worktreeRows = (v.worktrees as Array<Record<string, unknown>> | undefined) ?? [];
	const authorRows = (v.recent_authors as Array<Record<string, unknown>> | undefined) ?? [];
	return {
		branches: branchRows.map(toBranchEntry),
		tags: tagRows.map(toTagEntry),
		remotes: remoteRows.map(toRemoteEntry),
		stash: stashRows.map(toStashEntry),
		worktrees: worktreeRows.map(toWorktreeEntry),
		recentBranches: (v.recent_branches as string[]) ?? [],
		recentAuthors: authorRows.map((row) => ({
			name: String(row.name ?? ''),
			email: String(row.email ?? ''),
			lastTimestamp: Number(row.last_timestamp ?? 0),
		})),
		myMessages: (v.my_messages as string[]) ?? [],
		messageTemplate: (v.message_template as string | null) ?? null,
		errors: (v.errors as Record<string, string>) ?? {},
	};
}

export interface RepositoryRisk {
	root: string;
	gitCommonDir: string;
	fingerprint: string;
	items: RiskItem[];
}

export interface CredentialHelperInfo {
	origin: string;
	helper: string;
}

export interface GitDiagnostics {
	program: string;
	version: string | null;
	minVersion: string;
	meetsMinimum: boolean;
	programError: string | null;
	credentialHelpers: CredentialHelperInfo[];
	repository: RepositoryRisk | null;
	trust: GitTrustView | null;
}

export async function getGitDiagnostics(directory?: string): Promise<GitDiagnostics> {
	const data = await call<Record<string, unknown>>(
		client.GET('/api/v1/git/diagnostics', { ...directoryHeaders(directory) }),
	);
	const v = requireData(data, 'Git diagnostics') as Record<string, unknown>;
	const repoRaw = v.repository as Record<string, unknown> | null | undefined;
	const repoItems = (repoRaw?.items as Array<Record<string, unknown>> | undefined) ?? [];
	return {
		program: String(v.program ?? ''),
		version: (v.version as string | null) ?? null,
		minVersion: String(v.min_version ?? ''),
		meetsMinimum: Boolean(v.meets_minimum ?? false),
		programError: (v.program_error as string | null) ?? null,
		credentialHelpers: (
			(v.credential_helpers as Array<Record<string, unknown>> | undefined) ?? []
		).map((row) => ({
			origin: String(row.origin ?? ''),
			helper: String(row.helper ?? ''),
		})),
		repository: repoRaw
			? {
					root: String(repoRaw.root ?? ''),
					gitCommonDir: String(repoRaw.git_common_dir ?? ''),
					fingerprint: String(repoRaw.fingerprint ?? ''),
					items: repoItems.map(toRiskItem),
				}
			: null,
		trust: v.trust ? toTrustView(v.trust) : null,
	};
}

export async function clearSavedCredential(
	host: string,
	username?: string,
	directory?: string,
): Promise<{ host: string; rejected: boolean }> {
	const data = await call<Record<string, unknown>>(
		client.POST('/api/v1/git/credentials/clear', {
			body: { host, username: username?.trim() ? username.trim() : undefined },
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, 'Clear saved credential') as Record<string, unknown>;
	return {
		host: String(v.host ?? host),
		rejected: Boolean(v.rejected ?? false),
	};
}

export async function discoverRepos(depth = 2, directory?: string): Promise<DiscoverView> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/discover', {
			params: { query: { depth } },
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, 'Git discover') as Record<string, unknown>;
	return {
		currentRoot: (v.current_root as string | null) ?? null,
		roots: (v.roots as string[]) ?? [],
	};
}

/** Linked worktrees of the user repository, read-only. */
export async function listWorktrees(directory?: string): Promise<WorktreeEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/git/worktrees', { ...directoryHeaders(directory) }),
	);
	const rows = requireData(data, 'Git worktrees') as Array<Record<string, unknown>>;
	return (Array.isArray(rows) ? rows : []).map(toWorktreeEntry);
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
): Promise<{ message: string; echo: string; directory?: string; output?: string }> {
	const bodyParams: Record<string, string> = { ...params };
	if (options?.progressKey) {
		bodyParams.progress_key = options.progressKey;
	}
	const body = { action, params: bodyParams, confirm };
	const data = await call<{
		message?: string;
		echo?: string;
		directory?: string;
		output?: string;
	}>(
		client.POST('/api/v1/git/action', {
			body,
			...directoryHeaders(directory),
		}),
	);
	const v = requireData(data, `Git action ${action}`);
	return {
		message: v.message ?? '',
		echo: v.echo ?? '',
		directory: v.directory,
		output: v.output,
	};
}
