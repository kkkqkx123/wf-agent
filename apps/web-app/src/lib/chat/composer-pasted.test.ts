import { describe, expect, it } from 'vitest';
import {
	atomicPastedRange,
	expandPastedText,
	pasteShouldCollapse,
	pastedLabel,
	pastedSpans,
	sanitizePastedText,
} from './composer-pasted';

describe('composer pasted text helpers', () => {
	it('strips ANSI escapes and folds CRLF while keeping tabs', () => {
		expect(sanitizePastedText('\x1b[31mred\x1b[0m\r\nplain\ttab')).toBe('red\nplain\ttab');
		expect(sanitizePastedText('a\x00b\x07c')).toBe('abc');
	});

	it('collapses only three-line or long pastes', () => {
		expect(pasteShouldCollapse('short')).toBe(false);
		expect(pasteShouldCollapse('one\ntwo\nthree')).toBe(true);
		expect(pasteShouldCollapse('x'.repeat(151))).toBe(true);
	});

	it('builds a head/tail preview label safe to parse back', () => {
		const body = 'const alpha = 1;\nreturn alpha;';
		const label = pastedLabel(2, body);
		expect(label.startsWith('[Pasted 2 ~2 lines | ')).toBe(true);
		expect(label).toContain('…');
		const spans = pastedSpans(label);
		expect(spans).toHaveLength(1);
		expect(spans[0].label).toBe(label);
		expect(pastedLabel(1, 'has [bracket]')).toBe('[Pasted 1 ~1 lines | has (bracket)]');
	});

	it('expands labels and snaps partial selections to whole chips', () => {
		const label = pastedLabel(1, 'a\nb\nc');
		const text = `before ${label} after`;
		const start = text.indexOf(label);
		expect(expandPastedText(text, [{ index: 1, label, body: 'a\nb\nc' }])).toBe(
			'before a\nb\nc after',
		);
		expect(atomicPastedRange(start + 2, start + 4, pastedSpans(text))).toEqual({
			start,
			end: start + label.length,
		});
	});
});
