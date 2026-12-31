import type { DiffFile } from '#lib/types/diff';

export interface TodoMatch {
	path: string;
	/** 1-based line number in the new file, or 0 when the hunk header is missing. */
	line: number;
	marker: string;
	text: string;
}

const TODO_MARKER = /\b(TODO|FIXME|XXX|HACK)\b/i;

/** Parse the new-file start line from a unified diff hunk header. */
export function hunkNewStart(header: string): number {
	const match = /\+(\d+)/.exec(header);
	if (!match) return 0;
	const value = Number(match[1]);
	return Number.isFinite(value) ? value : 0;
}

/**
 * Scan added lines of the pending diffs for TODO-style markers. Advisory
 * only: callers show the matches without blocking the commit.
 */
export function scanTodoLines(
	files: readonly { path: string; file: DiffFile }[],
): TodoMatch[] {
	const matches: TodoMatch[] = [];
	for (const entry of files) {
		let lineNo = 0;
		for (const line of entry.file.lines) {
			if (line.type === 'meta') {
				const start = hunkNewStart(line.text);
				if (start > 0) lineNo = start;
				continue;
			}
			if (line.type === 'del') continue;
			if (line.type === 'add') {
				const marker = TODO_MARKER.exec(line.text);
				if (marker) {
					matches.push({
						path: entry.path,
						line: lineNo,
						marker: (marker[1] ?? 'TODO').toUpperCase(),
						text: line.text.trim(),
					});
				}
			}
			lineNo += 1;
		}
	}
	return matches;
}

/** A template auto-filled into an empty composer must be edited before it can
 * be committed as-is. */
export function isUnchangedTemplate(message: string, template: string | null): boolean {
	if (!template) return false;
	const normalizedTemplate = template.trim();
	if (!normalizedTemplate) return false;
	return message.trim() === normalizedTemplate;
}

/** Whether an empty composer should receive the configured commit template. */
export function shouldAutoFillTemplate(message: string, template: string | null): boolean {
	if (!template || !template.trim()) return false;
	return message.trim() === '';
}
