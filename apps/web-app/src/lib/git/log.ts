import type {
	BranchEntry,
	CommitEntry,
	CommitFileEntry,
	CommitQueryParams,
	CommitRefs,
} from '#lib/services/git';

export type LogDocKind = 'main' | 'file';

export interface LogDoc {
	id: string;
	kind: LogDocKind;
	conn: string;
	path?: string;
}

export interface LogFilters {
	search: string;
	authors: string[];
	branches: string[];
	branchScope: 'all' | 'local' | 'remote';
	sinceDays: number | null;
	path: string;
	firstParent: boolean;
}

export const DEFAULT_LOG_FILTERS: LogFilters = {
	search: '',
	authors: [],
	branches: [],
	branchScope: 'all',
	sinceDays: null,
	path: '',
	firstParent: false,
};

/** One request page; the backend clamps every commit query to this bound. */
export const LOG_PAGE_SIZE = 200;
/** Rows kept in one document before deep history is reached through pin. */
export const LOG_MAX_ROWS = 10_000;

/** Stable document key: main log is singleton, file history is per (conn, path). */
export function logDocId(kind: LogDocKind, conn: string, path = ''): string {
	if (kind === 'main') return 'main';
	return `file:${conn}\n${path}`;
}

function cleanList(values: readonly string[]): string[] {
	const out: string[] = [];
	for (const raw of values) {
		const value = raw.trim();
		if (value && !out.includes(value)) out.push(value);
	}
	return out;
}

/** Convert the filter bar into the typed query consumed by `listCommits`. */
export function buildLogQuery(
	filters: LogFilters,
	offset: number,
	limit = LOG_PAGE_SIZE,
	pin?: string,
): CommitQueryParams {
	const search = filters.search.trim();
	const authors = cleanList(filters.authors);
	const branches = cleanList(filters.branches);
	const path = filters.path.trim();
	return {
		limit,
		offset,
		search: search || undefined,
		authors: authors.length > 0 ? authors : undefined,
		branches: branches.length > 0 ? branches : undefined,
		branchScope: branches.length === 0 && filters.branchScope !== 'all' ? filters.branchScope : undefined,
		sinceDays: filters.sinceDays && filters.sinceDays > 0 ? filters.sinceDays : undefined,
		paths: path ? [path] : undefined,
		firstParent: filters.firstParent || undefined,
		pin: pin?.trim() || undefined,
	};
}

/** Whether any main-log filter is narrowing the list. */
export function hasActiveFilters(filters: LogFilters): boolean {
	return (
		filters.search.trim() !== '' ||
		filters.path.trim() !== '' ||
		filters.authors.length > 0 ||
		filters.branches.length > 0 ||
		filters.branchScope !== 'all' ||
		(filters.sinceDays !== null && filters.sinceDays > 0) ||
		filters.firstParent
	);
}

/** File history keeps only the file path and optional line range; other filters do not apply. */
export function buildFileHistoryQuery(
	path: string,
	offset: number,
	limit = LOG_PAGE_SIZE,
	lineStart?: number,
	lineEnd?: number,
): CommitQueryParams {
	const hasRange = lineStart !== undefined && lineEnd !== undefined && lineStart > 0;
	return {
		limit,
		offset,
		file: path,
		lineStart: hasRange ? lineStart : undefined,
		lineEnd: hasRange ? lineEnd : undefined,
	};
}

/** Parse an optional `start-end` or single-line range for file history. */
export function parseLineRange(raw: string): { start: number; end: number } | null {
	const trimmed = raw.trim();
	if (!trimmed) return null;
	const match = /^(\d+)(?:\s*[-:,]\s*(\d+))?$/.exec(trimmed);
	if (!match) return null;
	const start = Number(match[1]);
	const end = match[2] ? Number(match[2]) : start;
	if (!Number.isInteger(start) || !Number.isInteger(end) || start <= 0 || end < start) return null;
	return { start, end };
}

/** Whether a commit row answers a typed revision (hash, branch, tag or HEAD). */
export function matchesRevision(commit: CommitEntry, revision: string): boolean {
	const rev = revision.trim();
	if (!rev) return false;
	if (commit.id === rev || commit.id.startsWith(rev) || commit.shortId === rev) return true;
	if (rev === 'HEAD' && commit.refs.head) return true;
	if (commit.refs.localBranches.includes(rev)) return true;
	if (commit.refs.remoteBranches.includes(rev)) return true;
	if (commit.refs.tags.includes(rev)) return true;
	return commit.refs.headBranch === rev;
}

export interface RefBadge {
	kind: 'head' | 'local' | 'remote' | 'tag';
	label: string;
}

/** Typed ref badges without duplicating the current branch in the local group. */
export function refBadges(refs: CommitRefs | undefined): RefBadge[] {
	if (!refs) return [];
	const out: RefBadge[] = [];
	if (refs.head) {
		out.push({
			kind: 'head',
			label: refs.headBranch ? `HEAD -> ${refs.headBranch}` : 'HEAD',
		});
	}
	for (const branch of refs.localBranches) {
		if (branch === refs.headBranch) continue;
		out.push({ kind: 'local', label: branch });
	}
	for (const branch of refs.remoteBranches) out.push({ kind: 'remote', label: branch });
	for (const tag of refs.tags) out.push({ kind: 'tag', label: tag });
	return out;
}

/** Split a remote-tracking branch name into its remote and branch parts. */
export function splitRemoteBranch(name: string): { remote: string; branch: string } | null {
	const at = name.indexOf('/');
	if (at <= 0 || at === name.length - 1) return null;
	return { remote: name.slice(0, at), branch: name.slice(at + 1) };
}

/**
 * Order selected commits for a batch operation. Timeline order is newest
 * first in every list, so cherry-pick walks oldest to newest and revert
 * walks newest to oldest, matching the `/git` workbench.
 */
export function orderSelectedForBatch(
	selectedIds: readonly string[],
	orderedIds: readonly string[],
	action: 'cherry-pick' | 'revert',
): string[] {
	const wanted = new Set(selectedIds);
	const timeline = orderedIds.filter((id) => wanted.has(id));
	return action === 'cherry-pick' ? [...timeline].reverse() : timeline;
}

/** Author and committer lines only differ when someone else committed it. */
export function committedByOther(commit: CommitEntry): boolean {
	if (commit.committerTimestamp === 0 && !commit.committerName) return false;
	return (
		commit.email.trim().toLowerCase() !== commit.committerEmail.trim().toLowerCase() ||
		commit.author.trim() !== commit.committerName.trim()
	);
}

const RELATIVE_STEPS: Array<[number, string]> = [
	[60, 'minute'],
	[60, 'hour'],
	[24, 'day'],
	[30, 'month'],
	[12, 'year'],
];

export interface RelativeTime {
	value: number;
	unit: string;
}

/** Coarse relative timestamp used by commit rows and detail headers. */
export function relativeTime(timestamp: number, now = Date.now()): RelativeTime {
	const epochSeconds = timestamp > 1e12 ? Math.floor(timestamp / 1000) : timestamp;
	const delta = Math.max(0, Math.floor(now / 1000) - epochSeconds);
	let value = delta;
	let unit = 'second';
	for (let i = 0; i < RELATIVE_STEPS.length; i += 1) {
		const [span, name] = RELATIVE_STEPS[i]!;
		if (value < span) break;
		value = Math.floor(value / span);
		unit = name;
	}
	return { value, unit };
}

/** Localized relative label; falls back to the raw unit when the runtime cannot format. */
export function relativeTimeText(timestamp: number, now = Date.now(), locale = 'en'): string {
	if (!timestamp) return '';
	const { value, unit } = relativeTime(timestamp, now);
	try {
		return new Intl.RelativeTimeFormat(locale, { numeric: 'auto' }).format(
			-value,
			unit as Intl.RelativeTimeFormatUnit,
		);
	} catch {
		return `${value} ${unit}`;
	}
}

/** Stable author color slot derived from the email hash. */
export function authorSlot(email: string): number {
	let hash = 0;
	for (let i = 0; i < email.length; i += 1) {
		hash = (hash * 31 + email.charCodeAt(i)) >>> 0;
	}
	return hash % 5;
}

/** File rows can share a directory collapse key under the log detail tree. */
export function parentDir(path: string): string {
	const at = path.lastIndexOf('/');
	return at < 0 ? '' : path.slice(0, at);
}

/** Group file rows by parent directory, preserving order within each directory. */
export function groupFilesByDir(
	files: readonly CommitFileEntry[],
): Array<{ dir: string; files: CommitFileEntry[] }> {
	const groups: Array<{ dir: string; files: CommitFileEntry[] }> = [];
	const index = new Map<string, number>();
	for (const file of files) {
		const dir = parentDir(file.path);
		const existing = index.get(dir);
		if (existing !== undefined) {
			groups[existing]!.files.push(file);
		} else {
			index.set(dir, groups.length);
			groups.push({ dir, files: [file] });
		}
	}
	return groups;
}

export interface RefTreeNode<T> {
	name: string;
	full: string;
	row: T | null;
	children: RefTreeNode<T>[];
}

/** Build a slash-separated tree for branch or tag names. */
export function buildRefTree<T extends { name: string }>(rows: readonly T[]): RefTreeNode<T>[] {
	const roots: RefTreeNode<T>[] = [];
	const lookup = new Map<string, RefTreeNode<T>>();
	for (const row of rows) {
		const parts = row.name.split('/').filter(Boolean);
		let siblings = roots;
		let prefix = '';
		let node: RefTreeNode<T> | null = null;
		for (let i = 0; i < parts.length; i += 1) {
			const part = parts[i]!;
			prefix = prefix ? `${prefix}/${part}` : part;
			let child = lookup.get(prefix);
			if (!child) {
				child = { name: part, full: prefix, row: null, children: [] };
				lookup.set(prefix, child);
				siblings.push(child);
			}
			node = child;
			siblings = child.children;
		}
		if (node) node.row = row;
	}
	const sortNodes = (nodes: RefTreeNode<T>[]): void => {
		nodes.sort((a, b) => a.name.localeCompare(b.name));
		for (const node of nodes) sortNodes(node.children);
	};
	sortNodes(roots);
	return roots;
}

export interface RefTreeRow<T> {
	depth: number;
	full: string;
	label: string;
	row: T | null;
	hasChildren: boolean;
	expanded: boolean;
}

/** Flatten a ref tree for rendering, respecting collapsed directory paths. */
export function flattenRefTree<T>(
	nodes: readonly RefTreeNode<T>[],
	collapsed: ReadonlySet<string>,
	depth = 0,
): RefTreeRow<T>[] {
	const out: RefTreeRow<T>[] = [];
	for (const node of nodes) {
		const hasChildren = node.children.length > 0;
		const expanded = !collapsed.has(node.full);
		if (node.row || hasChildren) {
			out.push({
				depth,
				full: node.full,
				label: node.name,
				row: node.row,
				hasChildren,
				expanded,
			});
		}
		if (hasChildren && expanded) {
			out.push(...flattenRefTree(node.children, collapsed, depth + 1));
		}
	}
	return out;
}

/** Branch rows split into recent, local, remote and tag groups for the ref panel. */
export function branchGroups<
	B extends Pick<BranchEntry, 'name' | 'remote'>,
	T extends { name: string },
>(refs: { branches: B[]; recentBranches: string[]; tags: T[] } | null): {
	recent: B[];
	local: B[];
	remote: B[];
	tags: T[];
} {
	if (!refs) return { recent: [], local: [], remote: [], tags: [] };
	const byName = new Map(refs.branches.map((branch) => [branch.name, branch]));
	const recent: B[] = [];
	const seen = new Set<string>();
	for (const name of refs.recentBranches) {
		const branch = byName.get(name);
		if (!branch || branch.remote || seen.has(name)) continue;
		seen.add(name);
		recent.push(branch);
	}
	return {
		recent,
		local: refs.branches.filter((branch) => !branch.remote && !seen.has(branch.name)),
		remote: refs.branches.filter((branch) => branch.remote),
		tags: refs.tags,
	};
}

/**
 * Merge file lists of several selected commits. Rows stay in selection
 * order; duplicate paths sum their non-null line counts and keep the first
 * status, which is the newest selected commit.
 */
export function mergeCommitFiles(
	selectedIds: readonly string[],
	filesByCommit: ReadonlyMap<string, CommitFileEntry[]>,
): CommitFileEntry[] {
	if (selectedIds.length === 1) return [...(filesByCommit.get(selectedIds[0]!) ?? [])];
	const out: CommitFileEntry[] = [];
	const index = new Map<string, number>();
	for (const id of selectedIds) {
		for (const file of filesByCommit.get(id) ?? []) {
			const existing = index.get(file.path);
			if (existing === undefined) {
				index.set(file.path, out.length);
				out.push({ ...file });
				continue;
			}
			const merged = out[existing]!;
			merged.binary = merged.binary || file.binary;
			merged.additions =
				merged.additions === null && file.additions === null
					? null
					: (merged.additions ?? 0) + (file.additions ?? 0);
			merged.deletions =
				merged.deletions === null && file.deletions === null
					? null
					: (merged.deletions ?? 0) + (file.deletions ?? 0);
			merged.renamedFrom = merged.renamedFrom ?? file.renamedFrom;
		}
	}
	return out;
}
