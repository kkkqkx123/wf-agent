/** One per-line change marker in the editor gutter. `line` is the anchor
 * line in the current buffer; `oldStart..oldEnd` / `newStart..newEnd` are
 * 1-based inclusive ranges in the baseline and current buffer so the
 * anchored card can show the original snippet and step through changes. */
export interface GutterMark {
	line: number;
	kind: 'add' | 'change' | 'delete';
	hover: string;
	oldStart: number;
	oldEnd: number;
	newStart: number;
	newEnd: number;
	originalLines: string[];
	currentLines: string[];
}

export interface GitLineMap {
	marks: GutterMark[];
	changeLines: number[];
	overflow: boolean;
}

const MAX_MARKS = 200;
const HOVER_SNIPPET_LINES = 8;

/** Above this many DP cells the middle block falls back to one replace
 * region so huge files never stall the editor on every keystroke. */
const MAX_DP_CELLS = 1_500_000;

function splitLines(text: string): string[] {
	if (text === '') return [];
	return text.split('\n');
}

type Op = { type: 'equal' | 'add' | 'del'; line: string };

function pushReplaced(ops: Op[], aMid: string[], bMid: string[]): void {
	for (const line of aMid) ops.push({ type: 'del', line });
	for (const line of bMid) ops.push({ type: 'add', line });
}

function dpDiff(a: string[], b: string[]): Op[] {
	const n = a.length;
	const m = b.length;
	// Suffix LCS lengths; rows are (n + 1) by (m + 1).
	const lcs: Int32Array[] = [];
	for (let i = 0; i <= n; i += 1) lcs.push(new Int32Array(m + 1));
	for (let i = n - 1; i >= 0; i -= 1) {
		const row = lcs[i]!;
		const down = lcs[i + 1]!;
		for (let j = m - 1; j >= 0; j -= 1) {
			row[j] = a[i] === b[j] ? down[j + 1]! + 1 : Math.max(down[j]!, row[j + 1]!);
		}
	}
	const ops: Op[] = [];
	let i = 0;
	let j = 0;
	while (i < n && j < m) {
		if (a[i] === b[j]) {
			ops.push({ type: 'equal', line: a[i]! });
			i += 1;
			j += 1;
		} else if (lcs[i + 1]![j]! >= lcs[i]![j + 1]!) {
			ops.push({ type: 'del', line: a[i]! });
			i += 1;
		} else {
			ops.push({ type: 'add', line: b[j]! });
			j += 1;
		}
	}
	while (i < n) ops.push({ type: 'del', line: a[i++]! });
	while (j < m) ops.push({ type: 'add', line: b[j++]! });
	return ops;
}

/** Line-level diff: trim the common prefix and suffix first, then run an
 * LCS on the remaining middle (or treat it as one replacement when too big). */
export function diffLineOps(a: string[], b: string[]): Op[] {
	let start = 0;
	while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
	let aEnd = a.length;
	let bEnd = b.length;
	while (aEnd > start && bEnd > start && a[aEnd - 1] === b[bEnd - 1]) {
		aEnd -= 1;
		bEnd -= 1;
	}
	const ops: Op[] = [];
	for (let i = 0; i < start; i += 1) ops.push({ type: 'equal', line: a[i]! });
	const aMid = a.slice(start, aEnd);
	const bMid = b.slice(start, bEnd);
	if (aMid.length === 0 || bMid.length === 0) {
		pushReplaced(ops, aMid, bMid);
	} else if (aMid.length * bMid.length <= MAX_DP_CELLS) {
		ops.push(...dpDiff(aMid, bMid));
	} else {
		pushReplaced(ops, aMid, bMid);
	}
	for (let i = aEnd; i < a.length; i += 1) ops.push({ type: 'equal', line: a[i]! });
	return ops;
}

function snippet(lines: string[], prefix: string): string {
	return lines
		.slice(0, HOVER_SNIPPET_LINES)
		.map((line) => `${prefix}${line}`)
		.join('\n');
}

function buildHover(originalLines: string[], currentLines: string[]): string {
	const parts: string[] = [];
	if (originalLines.length > 0) parts.push(snippet(originalLines, '- '));
	if (currentLines.length > 0) parts.push(snippet(currentLines, '+ '));
	if (originalLines.length > HOVER_SNIPPET_LINES || currentLines.length > HOVER_SNIPPET_LINES) {
		parts.push('…');
	}
	return parts.join('\n');
}

/** Compute gutter marks for a baseline/current pair. Works on unsaved
 * buffers because both sides are plain text. */
export function computeLineMap(
	originalText: string,
	modifiedText: string,
	maxMarks = MAX_MARKS,
): GitLineMap {
	const original = splitLines(originalText);
	const modified = splitLines(modifiedText);
	const ops = diffLineOps(original, modified);
	const marks: GutterMark[] = [];
	let overflow = false;
	let oldLine = 1;
	let newLine = 1;
	let index = 0;
	while (index < ops.length) {
		const op = ops[index]!;
		if (op.type === 'equal') {
			oldLine += 1;
			newLine += 1;
			index += 1;
			continue;
		}
		const oldStart = oldLine;
		const newStart = newLine;
		const originalLines: string[] = [];
		const currentLines: string[] = [];
		while (index < ops.length && ops[index]!.type !== 'equal') {
			const edit = ops[index]!;
			if (edit.type === 'del') {
				originalLines.push(edit.line);
				oldLine += 1;
			} else {
				currentLines.push(edit.line);
				newLine += 1;
			}
			index += 1;
		}
		const oldEnd = oldLine - 1;
		const newEnd = newLine - 1;
		if (marks.length >= maxMarks) {
			overflow = true;
			continue;
		}
		const kind: GutterMark['kind'] =
			originalLines.length === 0 ? 'add' : currentLines.length === 0 ? 'delete' : 'change';
		// Deletions anchor on the next surviving line; at end of file they
		// clamp onto the last line so Monaco never gets an out-of-range line.
		const anchorLimit = Math.max(1, modified.length);
		const line = Math.min(Math.max(1, newStart), anchorLimit);
		marks.push({
			line,
			kind,
			hover: buildHover(originalLines, currentLines),
			oldStart,
			oldEnd,
			newStart,
			newEnd,
			originalLines,
			currentLines,
		});
	}
	const marksByLine = new Map<number, GutterMark>();
	for (const mark of marks) {
		if (!marksByLine.has(mark.line)) marksByLine.set(mark.line, mark);
	}
	const deduped = [...marksByLine.values()].sort((a, b) => a.line - b.line);
	return { marks: deduped, changeLines: deduped.map((mark) => mark.line), overflow };
}
