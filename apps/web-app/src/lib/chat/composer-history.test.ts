import { describe, expect, it } from 'vitest';
import {
	COMPOSER_HISTORY_KEY,
	COMPOSER_HISTORY_LIMIT,
	clearComposerHistory,
	composerHistoryKey,
	forgetHistoryEntry,
	historyNextIndex,
	historyPrevIndex,
	historyTextAt,
	isOnFirstLine,
	isOnLastLine,
	pushHistoryEntry,
} from '#lib/chat/composer-history';

describe('composerHistoryKey', () => {
	it('falls back to the bare legacy key in directory-less mode', () => {
		// Test pages carry no ?directory= param, so the namespace is empty.
		expect(composerHistoryKey()).toBe(COMPOSER_HISTORY_KEY);
	});
});

describe('pushHistoryEntry', () => {
	it('skips blank input and consecutive duplicates', () => {
		expect(pushHistoryEntry([], '   ')).toEqual([]);
		expect(pushHistoryEntry(['a'], 'a')).toEqual(['a']);
		expect(pushHistoryEntry(['a'], '  a  ')).toEqual(['a']);
	});

	it('appends newest last and caps at the limit', () => {
		expect(pushHistoryEntry(['a'], 'b')).toEqual(['a', 'b']);
		const full = Array.from({ length: COMPOSER_HISTORY_LIMIT }, (_, index) => `e${index}`);
		const next = pushHistoryEntry(full, 'new');
		expect(next).toHaveLength(COMPOSER_HISTORY_LIMIT);
		expect(next[0]).toBe('e1');
		expect(next[next.length - 1]).toBe('new');
	});
});

describe('history browse', () => {
	const entries = ['first', 'second', 'third'];

	it('maps index zero to the most recent entry', () => {
		expect(historyTextAt(entries, -1)).toBeNull();
		expect(historyTextAt(entries, 0)).toBe('third');
		expect(historyTextAt(entries, 2)).toBe('first');
		expect(historyTextAt(entries, 3)).toBeNull();
	});

	it('walks older on prev without wrapping and back to draft on next', () => {
		expect(historyPrevIndex(entries, -1)).toBe(0);
		expect(historyPrevIndex(entries, 1)).toBe(2);
		expect(historyPrevIndex(entries, 2)).toBe(2);
		expect(historyPrevIndex([], -1)).toBe(-1);
		expect(historyNextIndex(1)).toBe(0);
		expect(historyNextIndex(0)).toBe(-1);
		expect(historyNextIndex(-1)).toBe(-1);
	});
});

describe('forget and clear', () => {
	it('removes the recalled entry and keeps the rest in order', () => {
		const entries = ['first', 'second', 'third'];
		expect(forgetHistoryEntry(entries, 0)).toEqual(['first', 'second']);
		expect(forgetHistoryEntry(entries, 2)).toEqual(['second', 'third']);
		expect(forgetHistoryEntry(entries, 1)).toEqual(['first', 'third']);
	});

	it('leaves the list unchanged for draft and out-of-range positions', () => {
		const entries = ['first', 'second'];
		expect(forgetHistoryEntry(entries, -1)).toEqual(entries);
		expect(forgetHistoryEntry(entries, 2)).toEqual(entries);
		expect(forgetHistoryEntry([], 0)).toEqual([]);
	});

	it('clears to the empty list', () => {
		expect(clearComposerHistory()).toEqual([]);
	});
});

describe('line guards', () => {
	it('detects first and last visual lines by newline presence', () => {
		expect(isOnFirstLine('a\nb', 0)).toBe(true);
		expect(isOnFirstLine('a\nb', 1)).toBe(true);
		expect(isOnFirstLine('a\nb', 2)).toBe(false);
		expect(isOnLastLine('a\nb', 4)).toBe(true);
		expect(isOnLastLine('a\nb', 1)).toBe(false);
		expect(isOnFirstLine('single', 3)).toBe(true);
		expect(isOnLastLine('single', 3)).toBe(true);
	});
});
