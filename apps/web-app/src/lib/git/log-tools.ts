import type { CommitEntry } from '#lib/services/git';

export type RebaseCommand = 'pick' | 'reword' | 'edit' | 'squash' | 'fixup' | 'drop';

export const REBASE_COMMANDS: RebaseCommand[] = [
	'pick',
	'reword',
	'edit',
	'squash',
	'fixup',
	'drop',
];

export const EMPTY_TREE_ID = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';

export interface RebasePlanRow {
	commit: string;
	subject: string;
	command: RebaseCommand;
}

export interface RebasePlan {
	base: string;
	rows: RebasePlanRow[];
}

/** Build an interactive rebase plan from the newest-first commit list. With a
 * selected commit the plan covers that commit through HEAD and uses its parent
 * as base; otherwise it covers the newest `limit` commits. Rows run
 * oldest-first to match the `rebase -i` todo order. */
export function buildRebasePlan(
	commitsNewestFirst: readonly CommitEntry[],
	selectedId: string | null,
	limit = 10,
): RebasePlan | null {
	const selectedIndex = selectedId
		? commitsNewestFirst.findIndex((commit) => commit.id === selectedId)
		: -1;
	const picked =
		selectedIndex >= 0
			? commitsNewestFirst.slice(0, selectedIndex + 1)
			: commitsNewestFirst.slice(0, Math.max(1, limit));
	if (picked.length === 0) return null;
	const oldest = picked[picked.length - 1];
	if (!oldest) return null;
	const base =
		selectedIndex >= 0
			? (commitsNewestFirst[selectedIndex + 1]?.id ?? oldest.parents[0] ?? 'ROOT')
			: (commitsNewestFirst[picked.length]?.id ?? oldest.parents[0] ?? 'ROOT');
	return {
		base,
		rows: [...picked].reverse().map((commit) => ({
			commit: commit.id,
			subject: commit.subject,
			command: 'pick',
		})),
	};
}

export function moveRebaseRow(
	rows: readonly RebasePlanRow[],
	commit: string,
	delta: number,
): RebasePlanRow[] {
	const index = rows.findIndex((row) => row.commit === commit);
	const target = index + delta;
	if (index < 0 || target < 0 || target >= rows.length) return [...rows];
	const next = [...rows];
	const [row] = next.splice(index, 1);
	if (row) next.splice(target, 0, row);
	return next;
}

export function serializeRebaseRows(
	rows: readonly RebasePlanRow[],
): string {
	return JSON.stringify(rows.map((row) => ({ command: row.command, commit: row.commit })));
}

/** Compare range for exactly two selected commits: older first, newer second. */
export function compareRange(
	selectedIds: readonly string[],
	commitsNewestFirst: readonly CommitEntry[],
): { from: string; to: string } | null {
	if (selectedIds.length !== 2) return null;
	const ids = commitsNewestFirst.map((commit) => commit.id);
	const first = selectedIds[0] ?? '';
	const second = selectedIds[1] ?? '';
	const a = ids.indexOf(first);
	const b = ids.indexOf(second);
	if (a < 0 || b < 0 || a === b) return null;
	return a < b ? { from: second, to: first } : { from: first, to: second };
}

/** Turn selected commits into oldest-first commit ranges for a combined diff. */
export function selectedCommitRanges(
	selectedIds: readonly string[],
	commitsNewestFirst: readonly CommitEntry[],
): Array<{ commit: string; parent: string }> {
	const byId = new Map(commitsNewestFirst.map((commit, index) => [commit.id, { commit, index }]));
	return selectedIds
		.map((id) => byId.get(id))
		.filter((entry): entry is { commit: CommitEntry; index: number } => Boolean(entry))
		.sort((a, b) => b.index - a.index)
		.map(({ commit }) => ({
			commit: commit.id,
			parent: commit.parents[0] ?? EMPTY_TREE_ID,
		}));
}

/** Up to two initials for a compact author avatar. */
export function authorInitials(name: string): string {
	const parts = name.trim().split(/\s+/).filter(Boolean);
	if (parts.length === 0) return '?';
	if (parts.length === 1) return (parts[0] ?? '?').slice(0, 2).toUpperCase();
	return `${(parts[0] ?? '').charAt(0)}${(parts[parts.length - 1] ?? '').charAt(0)}`.toUpperCase();
}
