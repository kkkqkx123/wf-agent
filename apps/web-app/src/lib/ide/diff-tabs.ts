/** Comparison base for an IDE diff tab. Only the working-tree side is
 * ever editable; staged snapshots and commit ranges stay read-only. */
export type DiffBase =
	{ kind: 'unstaged' } | { kind: 'staged' } | { kind: 'commit'; commit: string; parent: string };

export interface DiffTarget {
	path: string;
	base: DiffBase;
	/** Owning connection directory snapshot, if any. */
	conn?: string;
}

/** Stable tab key: one tab per file per base per connection. */
export function diffKeyFor(target: DiffTarget): string {
	const conn = target.conn ?? '';
	switch (target.base.kind) {
		case 'unstaged':
			return `unstaged:${conn}\n${target.path}`;
		case 'staged':
			return `staged:${conn}\n${target.path}`;
		case 'commit':
			return `commit:${target.base.commit}:${conn}\n${target.path}`;
	}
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
