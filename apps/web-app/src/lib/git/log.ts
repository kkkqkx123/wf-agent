import type { CommitEntry, CommitQueryParams, CommitRefs } from '#lib/services/git';

export type LogDocKind = 'main' | 'file';

export interface LogDoc {
	id: string;
	kind: LogDocKind;
	conn: string;
	path?: string;
}

export interface LogFilters {
	search: string;
	author: string;
	branch: string;
	branchScope: 'all' | 'local' | 'remote';
	sinceDays: number | null;
	path: string;
	firstParent: boolean;
}

export const DEFAULT_LOG_FILTERS: LogFilters = {
	search: '',
	author: '',
	branch: '',
	branchScope: 'all',
	sinceDays: null,
	path: '',
	firstParent: false,
};

export const LOG_PAGE_SIZE = 100;

/** Stable document key: main log is singleton, file history is per (conn, path). */
export function logDocId(kind: LogDocKind, conn: string, path = ''): string {
	if (kind === 'main') return 'main';
	return `file:${conn}\n${path}`;
}

/** Convert the filter bar into the typed query consumed by `listCommits`. */
export function buildLogQuery(
	filters: LogFilters,
	offset: number,
	limit = LOG_PAGE_SIZE,
	pin?: string,
): CommitQueryParams {
	const search = filters.search.trim();
	const author = filters.author.trim();
	const path = filters.path.trim();
	const branch = filters.branch.trim();
	const query: CommitQueryParams = {
		limit,
		offset,
		search: search || undefined,
		authors: author ? [author] : undefined,
		branches: branch ? [branch] : undefined,
		branchScope: !branch && filters.branchScope !== 'all' ? filters.branchScope : undefined,
		sinceDays: filters.sinceDays && filters.sinceDays > 0 ? filters.sinceDays : undefined,
		paths: path ? [path] : undefined,
		firstParent: filters.firstParent || undefined,
		pin: pin?.trim() || undefined,
	};
	return query;
}

/** File history keeps only the file path and optional line range; other filters do not apply. */
export function buildFileHistoryQuery(
	path: string,
	offset: number,
	limit = LOG_PAGE_SIZE,
	lineStart?: number,
	lineEnd?: number,
): CommitQueryParams {
	return {
		limit,
		offset,
		file: path,
		lineStart: lineStart && lineStart > 0 ? lineStart : undefined,
		lineEnd: lineEnd && lineEnd > 0 ? lineEnd : undefined,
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

/** Stable author color slot derived from the email hash. */
export function authorSlot(email: string): number {
	let hash = 0;
	for (let i = 0; i < email.length; i += 1) {
		hash = (hash * 31 + email.charCodeAt(i)) >>> 0;
	}
	return hash % 6;
}

/** File rows can share a directory collapse key under the log detail tree. */
export function parentDir(path: string): string {
	const at = path.lastIndexOf('/');
	return at < 0 ? '' : path.slice(0, at);
}
