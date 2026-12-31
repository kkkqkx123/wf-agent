import { describe, expect, it } from 'vitest';
import type { BlameLine } from '#lib/services/git';
import { blameByLine, blameColumnRows, blameLabel, isUncommittedBlame } from './blame';

function line(overrides: Partial<BlameLine>): BlameLine {
	return {
		lineNo: 1,
		commit: 'abcdef1234567890',
		shortCommit: 'abcdef1',
		author: 'Ada',
		authorEmail: 'ada@example.com',
		timestamp: 1704067200,
		summary: 'Initial commit',
		content: 'hello',
		...overrides,
	};
}

describe('blame helpers', () => {
	it('recognizes uncommitted blame rows', () => {
		expect(isUncommittedBlame(line({ commit: '' }))).toBe(true);
		expect(isUncommittedBlame(line({ commit: '0000000000000000' }))).toBe(true);
		expect(isUncommittedBlame(line({}))).toBe(false);
	});

	it('formats compact labels and aligns rows by line number', () => {
		expect(blameLabel(line({}), 'Uncommitted')).toBe('Ada · abcdef1 · 2024-01-01');
		expect(blameLabel(line({ commit: '' }), 'Uncommitted')).toBe('Uncommitted');
		const rows = blameColumnRows([line({ lineNo: 2, author: 'Grace' })], 3);
		expect(rows).toHaveLength(3);
		expect(rows[0]).toBeNull();
		expect(rows[1]?.author).toBe('Grace');
		expect(blameByLine([line({ lineNo: 2 })]).has(2)).toBe(true);
	});
});
