import { describe, expect, it } from 'vitest';
import { computeLineMap, diffLineOps } from './git-diff-lines';

describe('computeLineMap', () => {
	it('produces no marks for identical content', () => {
		const map = computeLineMap('one\ntwo\n', 'one\ntwo\n');
		expect(map.marks).toEqual([]);
		expect(map.changeLines).toEqual([]);
		expect(map.overflow).toBe(false);
	});

	it('marks added lines with the new line range', () => {
		const map = computeLineMap('one\ntwo\n', 'one\ninserted\ntwo\n');
		expect(map.marks).toHaveLength(1);
		const mark = map.marks[0]!;
		expect(mark.kind).toBe('add');
		expect(mark.line).toBe(2);
		expect(mark.newStart).toBe(2);
		expect(mark.newEnd).toBe(2);
		expect(mark.originalLines).toEqual([]);
		expect(mark.currentLines).toEqual(['inserted']);
	});

	it('marks deleted lines anchored on the surviving line', () => {
		const map = computeLineMap('one\ntwo\nthree\n', 'one\nthree\n');
		expect(map.marks).toHaveLength(1);
		const mark = map.marks[0]!;
		expect(mark.kind).toBe('delete');
		expect(mark.line).toBe(2);
		expect(mark.oldStart).toBe(2);
		expect(mark.oldEnd).toBe(2);
		expect(mark.originalLines).toEqual(['two']);
	});

	it('marks a replaced block as change with both sides', () => {
		const map = computeLineMap('a\nold\nb\n', 'a\nnew\nb\n');
		expect(map.marks).toHaveLength(1);
		const mark = map.marks[0]!;
		expect(mark.kind).toBe('change');
		expect(mark.line).toBe(2);
		expect(mark.originalLines).toEqual(['old']);
		expect(mark.currentLines).toEqual(['new']);
	});

	it('clamps a trailing deletion anchor to the last current line', () => {
		const map = computeLineMap('a\nb\nc', 'a');
		expect(map.marks).toHaveLength(1);
		expect(map.marks[0]!.kind).toBe('delete');
		expect(map.marks[0]!.line).toBe(1);
	});

	it('caps marks and flags overflow', () => {
		const original = Array.from({ length: 10 }, (_, i) => `line ${i}`);
		const modified = original.map((line, i) => (i % 2 === 0 ? `changed ${i}` : line));
		const map = computeLineMap(original.join('\n'), modified.join('\n'), 3);
		expect(map.marks).toHaveLength(3);
		expect(map.overflow).toBe(true);
	});
});

describe('diffLineOps', () => {
	it('keeps equal lines and emits add/delete edits around them', () => {
		const ops = diffLineOps(['a', 'b', 'c'], ['a', 'x', 'c']);
		expect(ops.map((op) => op.type)).toEqual(['equal', 'del', 'add', 'equal']);
	});
});
