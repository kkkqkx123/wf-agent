import { parseConflictBlocks } from '#lib/git/conflicts';

export interface MergeSides {
	ours: string;
	base: string;
	theirs: string;
}

/**
 * Project one conflicted buffer onto the three sides of a three-way view.
 * Conflict blocks keep their existing parse format; each side keeps the
 * surrounding non-conflict lines and substitutes only its own block lines.
 */
export function buildMergeSides(text: string): MergeSides {
	const lines = text.split('\n');
	const blocks = parseConflictBlocks(lines);
	const ours: string[] = [];
	const base: string[] = [];
	const theirs: string[] = [];
	let cursor = 0;
	for (const block of blocks) {
		const start = Math.max(0, block.startLine - 1);
		const end = Math.max(start, block.endLine);
		const context = lines.slice(cursor, start);
		ours.push(...context);
		base.push(...context);
		theirs.push(...context);
		ours.push(...block.oursLines);
		base.push(...(block.hasBase ? block.baseLines : block.oursLines));
		theirs.push(...block.theirsLines);
		cursor = end;
	}
	const tail = lines.slice(cursor);
	ours.push(...tail);
	base.push(...tail);
	theirs.push(...tail);
	return {
		ours: ours.join('\n'),
		base: base.join('\n'),
		theirs: theirs.join('\n'),
	};
}

/** Map a scroll offset from one pane to another proportionally. */
export function syncScrollOffset(
	sourceScrollTop: number,
	sourceScrollHeight: number,
	sourceClientHeight: number,
	targetScrollHeight: number,
	targetClientHeight: number,
): number {
	const sourceRange = Math.max(0, sourceScrollHeight - sourceClientHeight);
	const targetRange = Math.max(0, targetScrollHeight - targetClientHeight);
	if (sourceRange <= 0 || targetRange <= 0) return 0;
	const ratio = Math.min(1, Math.max(0, sourceScrollTop / sourceRange));
	return Math.round(ratio * targetRange);
}
