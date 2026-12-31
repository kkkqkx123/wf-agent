import { describe, expect, it } from 'vitest';
import {
	applySemanticTokenEdits,
	documentHighlightKind,
	foldingKindFor,
	lspDiagnosticCode,
	lspDiagnosticTags,
	sameFileDefinitionRange,
} from './lsp-convert';

describe('foldingKindFor', () => {
	it('maps LSP kind strings to editor kinds', () => {
		expect(foldingKindFor('comment')).toBe('comment');
		expect(foldingKindFor('imports')).toBe('imports');
		expect(foldingKindFor('region')).toBe('region');
	});

	it('ignores numeric and unknown kinds', () => {
		expect(foldingKindFor(1)).toBeNull();
		expect(foldingKindFor('other')).toBeNull();
		expect(foldingKindFor(undefined)).toBeNull();
	});
});

describe('applySemanticTokenEdits', () => {
	it('applies insert, replace and delete edits in order', () => {
		const data = Uint32Array.from([1, 2, 3, 4, 5]);
		const next = applySemanticTokenEdits(data, [
			{ start: 1, deleteCount: 2, data: [9, 8, 7] },
			{ start: 5, deleteCount: 1 },
		]);
		expect(next).not.toBeNull();
		expect(Array.from(next ?? [])).toEqual([1, 9, 8, 7, 4]);
	});

	it('returns null for out-of-range edits', () => {
		const data = Uint32Array.from([1, 2, 3]);
		expect(applySemanticTokenEdits(data, [{ start: 2, deleteCount: 5 }])).toBeNull();
		expect(applySemanticTokenEdits(data, [{ start: -1, deleteCount: 0 }])).toBeNull();
		expect(applySemanticTokenEdits(data, [{ start: 0.5, deleteCount: 0 }])).toBeNull();
	});
});

describe('sameFileDefinitionRange', () => {
	const source = [
		'import { helper } from "./util";',
		'',
		'export function greet(name: string) {',
		'\treturn helper(name);',
		'}',
		'',
		'pub fn helper(value: &str) -> usize {',
		'\tvalue.len()',
		'}',
		'',
		'const answer = 42;',
	].join('\n');

	it('finds a declaration using common keyword forms', () => {
		const range = sameFileDefinitionRange(source, 'helper', 3);
		expect(range).toEqual({
			start: { line: 6, character: 7 },
			end: { line: 6, character: 13 },
		});
		const constRange = sameFileDefinitionRange(source, 'answer', 10);
		expect(constRange?.start).toEqual({ line: 10, character: 6 });
	});

	it('returns null when no declaration matches the word', () => {
		expect(sameFileDefinitionRange(source, 'missing', 0)).toBeNull();
		expect(sameFileDefinitionRange(source, '', 0)).toBeNull();
	});
});

describe('diagnostic helpers', () => {
	it('normalizes diagnostic codes', () => {
		expect(lspDiagnosticCode('E0308')).toBe('E0308');
		expect(lspDiagnosticCode(2322)).toBe('2322');
		expect(lspDiagnosticCode({ value: 'unused', target: 'wf://work/a.rs' })).toBe('unused');
		expect(lspDiagnosticCode(undefined)).toBeUndefined();
	});

	it('keeps known diagnostic tags only', () => {
		expect(lspDiagnosticTags([1, 2, 9])).toEqual([1, 2]);
		expect(lspDiagnosticTags([9])).toBeUndefined();
		expect(lspDiagnosticTags(undefined)).toBeUndefined();
	});
});

describe('documentHighlightKind', () => {
	it('maps LSP highlight kinds to the 0-based enum', () => {
		expect(documentHighlightKind(1)).toBe(0);
		expect(documentHighlightKind(2)).toBe(1);
		expect(documentHighlightKind(3)).toBe(2);
		expect(documentHighlightKind(undefined)).toBe(0);
	});
});
