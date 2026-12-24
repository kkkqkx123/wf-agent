/** One side of a comparison: the working-tree buffer, the index, or a
 * commit revision. A diff is a pair of sides, so ranges and commit bases
 * share one loading model instead of separate branches per base kind. */
export type DiffSide = { kind: 'worktree' } | { kind: 'staged' } | { kind: 'commit'; rev: string };

/** Comparison base for an IDE diff tab. Only a worktree right side is ever
 * editable; staged snapshots, commits and ranges stay read-only. */
export type DiffBase =
	| { kind: 'unstaged' }
	| { kind: 'staged' }
	| { kind: 'commit'; commit: string; parent: string }
	| { kind: 'range'; from: string; to: string };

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
	return path.split('/').pop() ?? path;
}
