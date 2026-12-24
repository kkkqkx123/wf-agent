import type { GitFile } from '#lib/services/git';

export type GitBadgeLevel =
	'added' | 'modified' | 'deleted' | 'renamed' | 'conflicted' | 'untracked';

const SEVERITY: Record<GitBadgeLevel, number> = {
	conflicted: 6,
	renamed: 5,
	deleted: 4,
	added: 3,
	modified: 2,
	untracked: 1,
};

/** An entry is in conflict when either side reports an unmerged state. */
export function isConflictedFile(file: Pick<GitFile, 'staged' | 'unstaged'>): boolean {
	const { staged, unstaged } = file;
	return (
		staged === 'U' ||
		unstaged === 'U' ||
		(staged === 'A' && unstaged === 'A') ||
		(staged === 'D' && unstaged === 'D')
	);
}

/** An entry is untracked when git reports it with `?` markers. */
export function isUntrackedFile(file: Pick<GitFile, 'staged' | 'unstaged'>): boolean {
	return file.staged === '?' || file.unstaged === '?';
}

/** Map one git change row to its badge level. Clean rows resolve to null. */
export function badgeForFile(
	file: Pick<GitFile, 'staged' | 'unstaged' | 'renamedFrom'>,
): GitBadgeLevel | null {
	const { staged, unstaged } = file;
	if (isConflictedFile(file)) {
		return 'conflicted';
	}
	if (file.renamedFrom) return 'renamed';
	if (isUntrackedFile(file)) return 'untracked';
	if (staged === 'D' || unstaged === 'D') return 'deleted';
	if (staged === 'A' || unstaged === 'A') return 'added';
	if (staged !== '.' || unstaged !== '.') {
		return 'modified';
	}
	return null;
}

/** Aggregate descendant levels to the most severe one. */
export function aggregateBadges(
	levels: Iterable<GitBadgeLevel | null | undefined>,
): GitBadgeLevel | null {
	let best: GitBadgeLevel | null = null;
	for (const level of levels) {
		if (!level) continue;
		if (!best || SEVERITY[level] > SEVERITY[best]) best = level;
	}
	return best;
}

const DIR_SEVERITY: Record<Exclude<GitBadgeLevel, 'deleted'>, number> = {
	conflicted: 5,
	renamed: 4,
	added: 3,
	modified: 2,
	untracked: 1,
};

/**
 * Aggregate descendant levels for a directory. A deleted entry stays a file
 * badge only and does not propagate to its containing directory.
 */
export function aggregateDirBadges(
	levels: Iterable<GitBadgeLevel | null | undefined>,
): GitBadgeLevel | null {
	let best: Exclude<GitBadgeLevel, 'deleted'> | null = null;
	for (const level of levels) {
		if (!level || level === 'deleted') continue;
		if (!best || DIR_SEVERITY[level] > DIR_SEVERITY[best]) best = level;
	}
	return best;
}
