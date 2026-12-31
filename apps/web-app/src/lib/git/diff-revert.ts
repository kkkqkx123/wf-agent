import type { HunkSelectionBlock } from './selection';

export interface HunkNewRange {
	/** 1-based start line on the new (modified) side; 0 when the hunk only deletes. */
	start: number;
	/** Line count on the new side; 0 for a pure deletion hunk. */
	count: number;
}

/** Parse the new-side range from a unified diff hunk header. */
export function parseHunkNewRange(header: string): HunkNewRange | null {
	const match = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/.exec(header.trim());
	if (!match) return null;
	const start = Number(match[1]);
	const count = match[2] === undefined ? 1 : Number(match[2]);
	if (!Number.isFinite(start) || !Number.isFinite(count)) return null;
	return { start, count };
}

/**
 * Build the working-tree text that takes the left (original) side for the
 * selected changes. Selection keys follow `FileDiffTab`: `${filePath}:${hunk}`.
 * Whole-hunk selection covers every selectable line of that hunk. Hunks are
 * applied from the bottom up so earlier line numbers stay valid.
 */
export function takeOriginalText(
	modified: string,
	blocks: readonly HunkSelectionBlock[],
	selectedByHunk: Readonly<Record<string, readonly number[]>>,
	filePath: string,
): string {
	const lines = modified.split('\n');
	const edits: Array<{ start: number; count: number; replacement: string[] }> = [];
	for (const block of blocks) {
		const selected = selectedByHunk[`${filePath}:${block.hunkIndex}`] ?? [];
		const valid = selected.filter((index) => block.selectable.includes(index));
		if (valid.length === 0) continue;
		const whole = valid.length === block.selectable.length;
		const range = parseHunkNewRange(block.header);
		if (!range) continue;
		const replacement: string[] = [];
		let modifiedCount = 0;
		for (const row of block.rows) {
			const { line } = row;
			if (line.type === 'context') {
				replacement.push(line.text);
				modifiedCount += 1;
			} else if (line.type === 'add') {
				modifiedCount += 1;
				if (!whole && !valid.includes(row.index)) replacement.push(line.text);
			} else if (line.type === 'del') {
				if (whole || valid.includes(row.index)) replacement.push(line.text);
			}
		}
		if (modifiedCount !== range.count) continue;
		const start = range.count === 0 ? range.start : range.start - 1;
		edits.push({ start, count: range.count, replacement });
	}
	edits.sort((a, b) => b.start - a.start);
	for (const edit of edits) {
		if (edit.start < 0 || edit.start + edit.count > lines.length) continue;
		lines.splice(edit.start, edit.count, ...edit.replacement);
	}
	return lines.join('\n');
}
