import type { CommitEntry, CommitFileEntry } from '#lib/services/git';
import { assignGraphLanes, type GraphRow } from './graph';

/** Per-document log view state; every document owns its own list and selection. */
export interface LogDocData {
	commits: CommitEntry[];
	graphRows: GraphRow[];
	graphTail: Array<string | null>;
	hasMore: boolean;
	reachedCap: boolean;
	loading: boolean;
	loadingMore: boolean;
	error: string | null;
	selected: string[];
	detailFiles: CommitFileEntry[];
	detailLoading: boolean;
	pin: string;
	lineRange: string;
}

export function emptyLogDoc(): LogDocData {
	return {
		commits: [],
		graphRows: [],
		graphTail: [],
		hasMore: false,
		reachedCap: false,
		loading: false,
		loadingMore: false,
		error: null,
		selected: [],
		detailFiles: [],
		detailLoading: false,
		pin: '',
		lineRange: '',
	};
}

export interface PageOptions {
	append: boolean;
	pageSize: number;
	maxRows: number;
}

/**
 * Apply one commit page to document state. Appends seed graph lanes from the
 * trailing window and dedupe by commit id; a fresh page resets the lanes.
 * Selection survives a page as long as the selected commit is still listed,
 * otherwise the newest row becomes selected.
 */
export function applyCommitPage(data: LogDocData, rows: CommitEntry[], options: PageOptions): LogDocData {
	const seen = new Set(options.append ? data.commits.map((commit) => commit.id) : []);
	const fresh = rows.filter((row) => {
		if (seen.has(row.id)) return false;
		seen.add(row.id);
		return true;
	});
	const commits = options.append ? [...data.commits, ...fresh] : fresh;
	const graph = options.append
		? assignGraphLanes(graphInput(fresh), data.graphTail)
		: assignGraphLanes(graphInput(fresh));
	const graphRows = options.append ? [...data.graphRows, ...graph.rows] : graph.rows;
	const graphTail = graph.tail;
	const kept = data.selected.filter((id) => commits.some((commit) => commit.id === id));
	const selected =
		kept.length > 0 ? kept : commits[0] ? [commits[0].id] : [];
	const reachedCap = commits.length >= options.maxRows;
	return {
		...data,
		commits,
		graphRows,
		graphTail,
		hasMore: rows.length >= options.pageSize && !reachedCap,
		reachedCap,
		selected,
	};
}

/** Graph edges use the display parents returned by the backend. */
function graphInput(commits: CommitEntry[]): Array<{ id: string; parents: string[] }> {
	return commits.map((commit) => ({
		id: commit.id,
		parents: commit.displayParents.length > 0 ? commit.displayParents : commit.parents,
	}));
}

export interface SelectionState {
	selected: string[];
	anchor: string | null;
}

export type SelectionMode = 'single' | 'toggle' | 'range';

/** Row click semantics: shift extends from the anchor, ctrl/cmd toggles. */
export function clickSelection(
	state: SelectionState,
	orderedIds: readonly string[],
	targetId: string,
	mode: SelectionMode,
): SelectionState {
	if (!orderedIds.includes(targetId)) return state;
	if (mode === 'toggle') {
		const selected = state.selected.includes(targetId)
			? state.selected.filter((id) => id !== targetId)
			: [...state.selected, targetId];
		return { selected, anchor: targetId };
	}
	if (mode === 'range') {
		const anchor = state.anchor && orderedIds.includes(state.anchor) ? state.anchor : targetId;
		const from = orderedIds.indexOf(anchor);
		const to = orderedIds.indexOf(targetId);
		if (from < 0 || to < 0) return { selected: [targetId], anchor: targetId };
		const start = Math.min(from, to);
		const end = Math.max(from, to);
		return { selected: orderedIds.slice(start, end + 1), anchor };
	}
	return { selected: [targetId], anchor: targetId };
}

/** Keyboard list navigation over the ordered rows; returns null at edges. */
export function moveSelectionByKey(
	state: SelectionState,
	orderedIds: readonly string[],
	key: string,
	pageSize = 10,
): SelectionState | null {
	if (orderedIds.length === 0) return null;
	const currentId = state.selected[state.selected.length - 1] ?? state.anchor;
	const current = currentId ? orderedIds.indexOf(currentId) : -1;
	let next = current;
	switch (key) {
		case 'ArrowDown':
			next = Math.min(orderedIds.length - 1, current + 1);
			break;
		case 'ArrowUp':
			next = Math.max(0, current - 1);
			break;
		case 'PageDown':
			next = Math.min(orderedIds.length - 1, Math.max(0, current) + pageSize);
			break;
		case 'PageUp':
			next = Math.max(0, Math.max(0, current) - pageSize);
			break;
		case 'Home':
			next = 0;
			break;
		case 'End':
			next = orderedIds.length - 1;
			break;
		default:
			return null;
	}
	const target = orderedIds[next];
	if (!target || (target === currentId && (key === 'ArrowUp' || key === 'ArrowDown'))) return null;
	return { selected: [target], anchor: target };
}

/** Bounded per-connection commit detail cache; entries are immutable. */
export class CommitDetailCache {
	private entries = new Map<string, CommitFileEntry[]>();

	constructor(private limit = 80) {}

	private key(conn: string, commitId: string): string {
		return `${conn}\n${commitId}`;
	}

	get(conn: string, commitId: string): CommitFileEntry[] | undefined {
		return this.entries.get(this.key(conn, commitId));
	}

	set(conn: string, commitId: string, files: CommitFileEntry[]): void {
		const key = this.key(conn, commitId);
		if (this.entries.has(key)) this.entries.delete(key);
		this.entries.set(key, files);
		while (this.entries.size > this.limit) {
			const oldest = this.entries.keys().next().value;
			if (oldest === undefined) break;
			this.entries.delete(oldest);
		}
	}

	clearConn(conn: string): void {
		for (const key of [...this.entries.keys()]) {
			if (key.startsWith(`${conn}\n`)) this.entries.delete(key);
		}
	}
}
