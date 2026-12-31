import { describe, expect, it } from 'vitest';
import type { DiffFile } from '#lib/types/diff';
import { splitSelectionHunks } from './selection';
import { parseHunkNewRange, takeOriginalText } from './diff-revert';

function diffFile(lines: DiffFile['lines']): DiffFile {
	return {
		path: 'src/app.ts',
		kind: 'modified',
		additions: 1,
		deletions: 1,
		binary: false,
		truncated: false,
		lines,
	};
}

const singleHunk = diffFile([
	{ type: 'meta', text: '@@ -1,2 +1,2 @@' },
	{ type: 'context', text: 'const a = 1;' },
	{ type: 'del', text: 'const b = 2;' },
	{ type: 'add', text: 'const b = 3;' },
]);

describe('parseHunkNewRange', () => {
	it('reads start and count, defaulting omitted counts to one', () => {
		expect(parseHunkNewRange('@@ -1,2 +1,2 @@')).toEqual({ start: 1, count: 2 });
		expect(parseHunkNewRange('@@ -10 +12 @@ fn main()')).toEqual({ start: 12, count: 1 });
		expect(parseHunkNewRange('@@ -1,2 +0,0 @@')).toEqual({ start: 0, count: 0 });
		expect(parseHunkNewRange('not a header')).toBeNull();
	});
});

describe('takeOriginalText', () => {
	const modified = 'const a = 1;\nconst b = 3;\n';

	it('returns the text unchanged without a selection', () => {
		const blocks = splitSelectionHunks(singleHunk);
		expect(takeOriginalText(modified, blocks, {}, 'src/app.ts')).toBe(modified);
	});

	it('restores the whole hunk when every selectable line is selected', () => {
		const blocks = splitSelectionHunks(singleHunk);
		const next = takeOriginalText(modified, blocks, { 'src/app.ts:0': [1, 2] }, 'src/app.ts');
		expect(next).toBe('const a = 1;\nconst b = 2;\n');
	});

	it('keeps the added line when only the deletion is selected', () => {
		const blocks = splitSelectionHunks(singleHunk);
		const next = takeOriginalText(modified, blocks, { 'src/app.ts:0': [1] }, 'src/app.ts');
		expect(next).toBe('const a = 1;\nconst b = 2;\nconst b = 3;\n');
	});

	it('drops the added line when only it is selected', () => {
		const blocks = splitSelectionHunks(singleHunk);
		const next = takeOriginalText(modified, blocks, { 'src/app.ts:0': [2] }, 'src/app.ts');
		expect(next).toBe('const a = 1;\n');
	});

	it('applies multiple hunks from the bottom up without line drift', () => {
		const file = diffFile([
			{ type: 'meta', text: '@@ -1,2 +1,2 @@' },
			{ type: 'context', text: 'a' },
			{ type: 'del', text: 'b' },
			{ type: 'add', text: 'B' },
			{ type: 'meta', text: '@@ -4,2 +4,2 @@' },
			{ type: 'context', text: 'd' },
			{ type: 'del', text: 'e' },
			{ type: 'add', text: 'E' },
		]);
		const blocks = splitSelectionHunks(file);
		const next = takeOriginalText(
			'a\nB\nc\nd\nE',
			blocks,
			{ 'src/app.ts:0': [1, 2], 'src/app.ts:1': [1, 2] },
			'src/app.ts',
		);
		expect(next).toBe('a\nb\nc\nd\ne');
	});

	it('skips hunks whose computed new-side count disagrees with the header', () => {
		const file = diffFile([
			{ type: 'meta', text: '@@ -1,2 +1,5 @@' },
			{ type: 'context', text: 'a' },
			{ type: 'add', text: 'B' },
		]);
		const blocks = splitSelectionHunks(file);
		expect(takeOriginalText('a\nB', blocks, { 'src/app.ts:0': [1] }, 'src/app.ts')).toBe('a\nB');
	});
});
