import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import type { HunkSelectionBlock, PartialSelectionEntry } from './selection';

export function partialKey(conn: string, path: string): string {
	return `${conn}\n${path}`;
}

/** Drop empty or malformed entries and collapse duplicates by hunk index. */
export function normalizePartialEntries(
	entries: readonly PartialSelectionEntry[],
): PartialSelectionEntry[] {
	const byHunk = new SvelteMap<number, PartialSelectionEntry>();
	for (const entry of entries) {
		if (!Number.isInteger(entry.hunkIndex) || entry.hunkIndex < 0) continue;
		if (entry.lines === null) {
			byHunk.set(entry.hunkIndex, { hunkIndex: entry.hunkIndex, lines: null });
			continue;
		}
		const lines = [...new SvelteSet(entry.lines)]
			.filter((line) => Number.isInteger(line) && line >= 0)
			.sort((a, b) => a - b);
		if (lines.length === 0) {
			byHunk.delete(entry.hunkIndex);
			continue;
		}
		byHunk.set(entry.hunkIndex, { hunkIndex: entry.hunkIndex, lines });
	}
	return [...byHunk.values()].sort((a, b) => a.hunkIndex - b.hunkIndex);
}

/**
 * Convert the per-hunk checkbox selection of one diff file into commit
 * selection entries. A hunk whose selectable lines are all checked becomes a
 * whole-hunk entry; partial hunks keep their line indexes.
 */
export function partialEntriesFromSelection(
	filePath: string,
	blocks: readonly HunkSelectionBlock[],
	selectedByHunk: Readonly<Record<string, readonly number[]>>,
): PartialSelectionEntry[] {
	const entries: PartialSelectionEntry[] = [];
	for (const block of blocks) {
		const selected = selectedByHunk[`${filePath}:${block.hunkIndex}`] ?? [];
		const valid = selected.filter((index) => block.selectable.includes(index));
		if (valid.length === 0) continue;
		if (valid.length === block.selectable.length) {
			entries.push({ hunkIndex: block.hunkIndex, lines: null });
		} else {
			entries.push({
				hunkIndex: block.hunkIndex,
				lines: [...valid].sort((a, b) => a - b),
			});
		}
	}
	return normalizePartialEntries(entries);
}

/**
 * Shared partial selection per (connection, path). The IDE commit panel and
 * the diff tab both read it so checked hunks/lines flow into `commit.direct`
 * without touching the real index.
 */
class PartialSelectionStore {
	private entries = $state(new SvelteMap<string, PartialSelectionEntry[]>());

	forPath(conn: string, path: string): PartialSelectionEntry[] {
		return this.entries.get(partialKey(conn, path)) ?? [];
	}

	/** Reactive list of paths under one connection that carry a partial selection. */
	pathsFor(conn: string): string[] {
		const prefix = `${conn}\n`;
		const out: string[] = [];
		for (const [key, value] of this.entries) {
			if (value.length === 0) continue;
			if (key.startsWith(prefix)) out.push(key.slice(prefix.length));
		}
		return out;
	}

	set(conn: string, path: string, entries: readonly PartialSelectionEntry[]): void {
		const key = partialKey(conn, path);
		const cleaned = normalizePartialEntries(entries);
		if (cleaned.length === 0) this.entries.delete(key);
		else this.entries.set(key, cleaned);
	}

	clear(conn: string, path: string): void {
		this.entries.delete(partialKey(conn, path));
	}

	clearPaths(conn: string, paths: readonly string[]): void {
		for (const path of paths) this.entries.delete(partialKey(conn, path));
	}

	/** Drop entries whose path no longer exists in the current snapshot. */
	prune(conn: string, paths: readonly string[]): void {
		const keep = new Set(paths);
		const prefix = `${conn}\n`;
		for (const key of [...this.entries.keys()]) {
			if (!key.startsWith(prefix)) continue;
			if (!keep.has(key.slice(prefix.length))) this.entries.delete(key);
		}
	}
}

export const partialSelection = new PartialSelectionStore();
