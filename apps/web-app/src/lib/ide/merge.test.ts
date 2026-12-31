import { describe, expect, it } from 'vitest';
import { buildMergeSides, syncScrollOffset } from './merge';

describe('three-way merge helpers', () => {
	it('projects a conflicted buffer onto ours, base and theirs', () => {
		const text = [
			'header',
			'<<<<<<< HEAD',
			'ours line',
			'||||||| base',
			'base line',
			'=======',
			'theirs line',
			'>>>>>>> branch',
			'footer',
		].join('\n');
		expect(buildMergeSides(text)).toEqual({
			ours: 'header\nours line\nfooter',
			base: 'header\nbase line\nfooter',
			theirs: 'header\ntheirs line\nfooter',
		});
	});

	it('keeps non-conflicted buffers identical on all sides', () => {
		const text = 'a\nb\nc';
		expect(buildMergeSides(text)).toEqual({ ours: text, base: text, theirs: text });
	});

	it('maps scroll offsets proportionally and clamps bounds', () => {
		expect(syncScrollOffset(50, 200, 100, 300, 100)).toBe(100);
		expect(syncScrollOffset(0, 200, 100, 300, 100)).toBe(0);
		expect(syncScrollOffset(999, 200, 100, 300, 100)).toBe(200);
		expect(syncScrollOffset(10, 100, 100, 300, 100)).toBe(0);
	});
});
