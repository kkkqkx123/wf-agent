import { describe, expect, it } from 'vitest';
import type { DiffFile } from '#lib/types/diff';
import {
	canDiscardSegment,
	canStageSegment,
	combinedSegments,
	combinedTotals,
	discardHunkAction,
	filterSegments,
	matchingLines,
	stageHunkAction,
	stepSegment,
	toggleCollapseAll,
	toggleCollapsed,
} from './combined-diff';

function diffFile(path: string, lines: DiffFile['lines'], additions = 1, deletions = 0): DiffFile {
	return {
		path,
		kind: 'M',
		additions,
		deletions,
		binary: false,
		truncated: false,
		lines,
	};
}

describe('combined diff segments', () => {
	const unstaged = diffFile('a.ts', [
		{ type: 'meta', text: '@@ -1 +1 @@' },
		{ type: 'add', text: '+const todo = 1;' },
	]);
	const staged = diffFile('b.ts', [{ type: 'add', text: '+staged line' }]);

	it('keeps the same path in different origins as distinct segments', () => {
		const segments = combinedSegments([
			{ origin: 'unstaged', label: 'unstaged', files: [unstaged] },
			{ origin: 'staged', label: 'staged', files: [unstaged] },
		]);
		expect(segments).toHaveLength(2);
		expect(new Set(segments.map((segment) => segment.key)).size).toBe(2);
		expect(combinedTotals(segments)).toEqual({ additions: 2, deletions: 0 });
	});

	it('filters by path and line text and reports matching lines', () => {
		const segments = combinedSegments([
			{ origin: 'unstaged', label: 'unstaged', files: [unstaged] },
			{ origin: 'staged', label: 'staged', files: [staged] },
		]);
		expect(filterSegments(segments, 'staged').map((segment) => segment.path)).toEqual(['b.ts']);
		expect(filterSegments(segments, 'todo')).toHaveLength(1);
		expect(matchingLines(unstaged, 'todo')).toEqual([1]);
	});

	it('steps, collapses and toggles all segments', () => {
		expect(stepSegment(0, 3, -1)).toBe(2);
		expect(stepSegment(2, 3, 1)).toBe(0);
		expect(stepSegment(0, 0, 1)).toBe(0);
		const collapsed = toggleCollapsed(new Set(), 'a');
		expect(collapsed.has('a')).toBe(true);
		expect(toggleCollapsed(collapsed, 'a').has('a')).toBe(false);
		expect([...toggleCollapseAll(['a', 'b'], new Set())]).toEqual(['a', 'b']);
		expect(toggleCollapseAll(['a', 'b'], new Set(['a', 'b'])).size).toBe(0);
	});

	it('maps per-hunk stage and discard actions by origin', () => {
		const [working] = combinedSegments([
			{ origin: 'unstaged', label: 'unstaged', files: [unstaged] },
		]);
		expect(working).toBeDefined();
		if (!working) return;
		expect(canStageSegment(working)).toBe(true);
		expect(canDiscardSegment(working)).toBe(true);
		expect(stageHunkAction(working, 0)).toEqual({
			action: 'stage.hunk',
			params: { path: 'a.ts', hunkIndex: '0' },
		});
		expect(stageHunkAction(working, null)).toEqual({
			action: 'stage.toggle',
			params: { path: 'a.ts' },
		});
		expect(discardHunkAction(working, 0)?.action).toBe('discard.hunk');

		const [indexed] = combinedSegments([
			{ origin: 'staged', label: 'staged', files: [staged] },
		]);
		if (!indexed) return;
		expect(stageHunkAction(indexed, 0)?.action).toBe('unstage.hunk');
		expect(canDiscardSegment(indexed)).toBe(false);

		const [committed] = combinedSegments([
			{ origin: 'commit', label: 'abc', files: [staged] },
		]);
		if (!committed) return;
		expect(canStageSegment(committed)).toBe(false);
		expect(stageHunkAction(committed, 0)).toBeNull();
	});
});
