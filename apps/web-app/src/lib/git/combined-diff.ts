import type { DiffFile } from '#lib/types/diff';
import { splitSelectionHunks, type HunkSelectionBlock } from '#lib/git/selection';

/** Origin of one combined diff segment; controls which per-segment actions
 * are available. Commit and range segments stay read-only. */
export type CombinedOrigin = 'unstaged' | 'staged' | 'commit' | 'range';

export interface CombinedSegment {
	key: string;
	path: string;
	origin: CombinedOrigin;
	/** Human label shown on the segment header (for example a commit id). */
	label: string;
	file: DiffFile;
}

export interface CombinedGroup {
	origin: CombinedOrigin;
	label: string;
	files: DiffFile[];
}

/** Flatten one or more diff groups into ordered segments. Duplicate paths in
 * different groups stay distinct (for example staged and unstaged edits of the
 * same file), so the key includes the origin and group label. */
export function combinedSegments(groups: readonly CombinedGroup[]): CombinedSegment[] {
	const segments: CombinedSegment[] = [];
	for (const group of groups) {
		for (const file of group.files) {
			segments.push({
				key: `${group.origin}:${group.label}:${file.path}`,
				path: file.path,
				origin: group.origin,
				label: group.label,
				file,
			});
		}
	}
	return segments;
}

/** Whether a single diff line matches a case-insensitive search query. */
export function lineMatches(text: string, query: string): boolean {
	const needle = query.trim().toLowerCase();
	if (!needle) return false;
	return text.toLowerCase().includes(needle);
}

/** Line indices (within `file.lines`) matching the query. */
export function matchingLines(file: DiffFile, query: string): number[] {
	const needle = query.trim();
	if (!needle) return [];
	const matches: number[] = [];
	file.lines.forEach((line, index) => {
		if (lineMatches(line.text, needle)) matches.push(index);
	});
	return matches;
}

/** Keep segments matching the query by path or any diff line. */
export function filterSegments(
	segments: readonly CombinedSegment[],
	query: string,
): CombinedSegment[] {
	const needle = query.trim().toLowerCase();
	if (!needle) return [...segments];
	return segments.filter(
		(segment) =>
			segment.path.toLowerCase().includes(needle) ||
			segment.file.lines.some((line) => lineMatches(line.text, needle)),
	);
}

/** Clamp and wrap segment navigation. Returns the same index when there are
 * no segments. */
export function stepSegment(index: number, count: number, delta: number): number {
	if (count <= 0) return 0;
	const next = (index + delta) % count;
	return next < 0 ? next + count : next;
}

export function toggleCollapsed(
	collapsed: ReadonlySet<string>,
	key: string,
): Set<string> {
	const next = new Set(collapsed);
	if (next.has(key)) next.delete(key);
	else next.add(key);
	return next;
}

/** Collapse every segment when any is expanded, otherwise expand all. */
export function toggleCollapseAll(
	keys: readonly string[],
	collapsed: ReadonlySet<string>,
): Set<string> {
	if (keys.length > 0 && keys.every((key) => collapsed.has(key))) return new Set();
	return new Set(keys);
}

export interface HunkAction {
	action: string;
	params: Record<string, string>;
}

function isStageable(origin: CombinedOrigin): boolean {
	return origin === 'unstaged' || origin === 'staged';
}

function isDiscardable(origin: CombinedOrigin): boolean {
	return origin === 'unstaged';
}

export function canStageSegment(segment: CombinedSegment): boolean {
	return isStageable(segment.origin) && !segment.file.binary;
}

export function canDiscardSegment(segment: CombinedSegment): boolean {
	return isDiscardable(segment.origin) && !segment.file.binary;
}

/** Per-hunk stage/unstage request for a segment. Returns null for read-only
 * segments. `all` selects every hunk; otherwise one hunk index applies. */
export function stageHunkAction(
	segment: CombinedSegment,
	hunkIndex: number | null,
): HunkAction | null {
	if (!isStageable(segment.origin)) return null;
	if (hunkIndex === null) {
		return {
			action: 'stage.toggle',
			params: { path: segment.path },
		};
	}
	return {
		action: segment.origin === 'staged' ? 'unstage.hunk' : 'stage.hunk',
		params: { path: segment.path, hunkIndex: String(hunkIndex) },
	};
}

/** Per-hunk discard request for a working-tree segment. */
export function discardHunkAction(
	segment: CombinedSegment,
	hunkIndex: number,
): HunkAction | null {
	if (!isDiscardable(segment.origin)) return null;
	return {
		action: 'discard.hunk',
		params: { path: segment.path, hunkIndex: String(hunkIndex) },
	};
}

export function segmentHunks(segment: CombinedSegment): HunkSelectionBlock[] {
	return splitSelectionHunks(segment.file);
}

/** Total additions/deletions across segments. */
export function combinedTotals(segments: readonly CombinedSegment[]): {
	additions: number;
	deletions: number;
} {
	let additions = 0;
	let deletions = 0;
	for (const segment of segments) {
		additions += segment.file.additions;
		deletions += segment.file.deletions;
	}
	return { additions, deletions };
}
