import { describe, expect, it } from 'vitest';
import type { DiffFile } from '#lib/types/diff';
import {
	hunkNewStart,
	isUnchangedTemplate,
	scanTodoLines,
	shouldAutoFillTemplate,
} from './commit-checks';

function file(lines: DiffFile['lines']): DiffFile {
	return {
		path: 'src/app.ts',
		kind: 'M',
		additions: 2,
		deletions: 1,
		binary: false,
		truncated: false,
		lines,
	};
}

describe('commit checks', () => {
	it('parses the new-file start line from hunk headers', () => {
		expect(hunkNewStart('@@ -10,3 +12,4 @@')).toBe(12);
		expect(hunkNewStart('@@ -1 +1 @@')).toBe(1);
		expect(hunkNewStart('not a header')).toBe(0);
	});

	it('scans only added lines and tracks new-file line numbers', () => {
		const diff = file([
			{ type: 'meta', text: '@@ -10,2 +10,3 @@' },
			{ type: 'context', text: ' const a = 1;' },
			{ type: 'del', text: '-// TODO old marker' },
			{ type: 'add', text: '+// TODO fix this' },
			{ type: 'add', text: '+const b = 2;' },
		]);
		const matches = scanTodoLines([{ path: 'src/app.ts', file: diff }]);
		expect(matches).toEqual([
			{ path: 'src/app.ts', line: 11, marker: 'TODO', text: '+// TODO fix this' },
		]);
	});

	it('detects an untouched auto-filled template', () => {
		expect(shouldAutoFillTemplate('', 'feat: ')).toBe(true);
		expect(shouldAutoFillTemplate('  ', 'feat: ')).toBe(true);
		expect(shouldAutoFillTemplate('typed', 'feat: ')).toBe(false);
		expect(shouldAutoFillTemplate('', null)).toBe(false);
		expect(isUnchangedTemplate('feat: ', 'feat: ')).toBe(true);
		expect(isUnchangedTemplate('feat: details', 'feat: ')).toBe(false);
		expect(isUnchangedTemplate('', null)).toBe(false);
	});
});
