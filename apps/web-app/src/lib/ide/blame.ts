import type { BlameLine } from '#lib/services/git';

/** Whether a blame row represents work that is not committed yet. */
export function isUncommittedBlame(entry: BlameLine): boolean {
	return !entry.commit || /^0+$/.test(entry.commit);
}

export function formatBlameDate(timestamp: number): string {
	if (!Number.isFinite(timestamp) || timestamp <= 0) return '';
	const date = new Date(timestamp * 1000);
	if (Number.isNaN(date.getTime())) return '';
	const year = date.getFullYear();
	const month = String(date.getMonth() + 1).padStart(2, '0');
	const day = String(date.getDate()).padStart(2, '0');
	return `${year}-${month}-${day}`;
}

/** Compact inline/column label: author, short commit and date. */
export function blameLabel(entry: BlameLine, uncommittedLabel: string): string {
	if (isUncommittedBlame(entry)) return uncommittedLabel;
	const short = entry.shortCommit || entry.commit.slice(0, 7);
	const when = formatBlameDate(entry.timestamp);
	return [entry.author, short, when].filter(Boolean).join(' · ');
}

/** Full hover text: summary, author identity and date. */
export function blameHover(entry: BlameLine, uncommittedLabel: string): string {
	if (isUncommittedBlame(entry)) return uncommittedLabel;
	const lines = [entry.summary, `${entry.author} <${entry.authorEmail}>`, formatBlameDate(entry.timestamp)]
		.filter(Boolean);
	return lines.join('\n');
}

/** Index blame rows by 1-based line number for editor and combined-diff use. */
export function blameByLine(entries: readonly BlameLine[]): Map<number, BlameLine> {
	const map = new Map<number, BlameLine>();
	for (const entry of entries) {
		if (entry.lineNo > 0) map.set(entry.lineNo, entry);
	}
	return map;
}

/** Align blame rows with an editor's line count. */
export function blameColumnRows(
	entries: readonly BlameLine[],
	lineCount: number,
): Array<BlameLine | null> {
	const byLine = blameByLine(entries);
	const rows: Array<BlameLine | null> = [];
	for (let line = 1; line <= Math.max(0, lineCount); line += 1) {
		rows.push(byLine.get(line) ?? null);
	}
	return rows;
}
