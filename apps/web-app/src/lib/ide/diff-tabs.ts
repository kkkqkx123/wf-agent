/** One side of a comparison: the working-tree buffer, the index, or a
 * commit revision. A diff is a pair of sides, so ranges and commit bases
 * share one loading model instead of separate branches per base kind. */
export type DiffSide = { kind: 'worktree' } | { kind: 'staged' } | { kind: 'commit'; rev: string };

/** Source of a combined multi-file diff tab. */
export type CombinedDiffSource =
	| { kind: 'uncommitted' }
	| { kind: 'commit'; commit: string; parent: string }
	| { kind: 'range'; from: string; to: string }
	| { kind: 'commits'; commits: Array<{ commit: string; parent: string }> };

/** Comparison base for an IDE diff tab. Only a worktree right side is ever
 * editable; staged snapshots, commits and ranges stay read-only. */
export type DiffBase =
	| { kind: 'unstaged' }
	| { kind: 'staged' }
	| { kind: 'commit'; commit: string; parent: string }
	| { kind: 'range'; from: string; to: string }
	| { kind: 'combined'; source: CombinedDiffSource };

/** Path placeholder used by combined multi-file diff tabs. */
export const COMBINED_DIFF_PATH = '';

export function isCombinedBase(base: DiffBase): base is { kind: 'combined'; source: CombinedDiffSource } {
	return base.kind === 'combined';
}

/** Stable key of a combined diff source, used for tab keys and reloads. */
export function combinedSourceKey(source: CombinedDiffSource): string {
	switch (source.kind) {
		case 'uncommitted':
			return 'uncommitted';
		case 'commit':
			return `commit:${source.parent}..${source.commit}`;
		case 'range':
			return `range:${source.from}..${source.to}`;
		case 'commits':
			return `commits:${source.commits.map((entry) => `${entry.parent}..${entry.commit}`).join(',')}`;
	}
}

export interface DiffTarget {
	path: string;
	base: DiffBase;
	/** Owning connection directory snapshot, if any. */
	conn?: string;
}

/** Stable key of the base, used for tab keys and reload effects. */
export function diffBaseKey(base: DiffBase): string {
	switch (base.kind) {
		case 'unstaged':
			return 'unstaged';
		case 'staged':
			return 'staged';
		case 'commit':
			return `commit:${base.parent}..${base.commit}`;
		case 'range':
			return `range:${base.from}..${base.to}`;
		case 'combined':
			return `combined:${combinedSourceKey(base.source)}`;
	}
}

/** Resolve a base into its two sides for shared loading (`HEAD` is the
 * default left side of working-tree comparisons). */
export function diffSides(base: DiffBase): { left: DiffSide; right: DiffSide } {
	switch (base.kind) {
		case 'unstaged':
			return { left: { kind: 'commit', rev: 'HEAD' }, right: { kind: 'worktree' } };
		case 'staged':
			return { left: { kind: 'commit', rev: 'HEAD' }, right: { kind: 'staged' } };
		case 'commit':
			return {
				left: { kind: 'commit', rev: base.parent },
				right: { kind: 'commit', rev: base.commit },
			};
		case 'range':
			return {
				left: { kind: 'commit', rev: base.from },
				right: { kind: 'commit', rev: base.to },
			};
		case 'combined':
			return { left: { kind: 'worktree' }, right: { kind: 'worktree' } };
	}
}

/** Stable tab key: one tab per file per base per connection. */
export function diffKeyFor(target: DiffTarget): string {
	const conn = target.conn ?? '';
	return `${diffBaseKey(target.base)}:${conn}\n${target.path}`;
}

/** Whether the modified side of this diff may be edited. */
export function diffEditable(base: DiffBase): boolean {
	return base.kind === 'unstaged';
}

/** Well-known empty tree object: the parent of a root commit. */
export const EMPTY_TREE_SHA = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';

export function fileNameOf(path: string): string {
	if (!path) return path;
	return path.split('/').pop() ?? path;
}
