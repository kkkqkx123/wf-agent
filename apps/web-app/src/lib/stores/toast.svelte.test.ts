import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { toasts, TOAST_MAX_VISIBLE, TOAST_TIMEOUT_MS } from './toast.svelte';

describe('ToastStore', () => {
	beforeEach(() => {
		vi.useFakeTimers({ now: 0, toFake: ['setTimeout', 'clearTimeout', 'Date'] });
		toasts.clear();
	});

	afterEach(() => {
		toasts.clear();
		vi.useRealTimers();
	});

	it('deduplicates identical tone and title and refreshes the timer', () => {
		const first = toasts.info('Saved');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default - 100);
		const second = toasts.info('Saved');

		// Same message returns the existing id and restarts the countdown.
		expect(second).toBe(first);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default - 100);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(100);
		expect(toasts.items).toHaveLength(0);
	});

	it('keeps same-title toasts distinct when the description differs', () => {
		toasts.error('Action failed', 'first cause');
		toasts.error('Action failed', 'second cause');
		expect(toasts.items).toHaveLength(2);
	});

	it('gives error toasts a longer lifetime than default toasts', () => {
		toasts.info('quick');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default);
		expect(toasts.items).toHaveLength(0);

		toasts.error('sticky');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.error - TOAST_TIMEOUT_MS.default);
		expect(toasts.items).toHaveLength(0);
	});

	it('caps visible toasts and drops the oldest beyond the limit', () => {
		for (let i = 0; i < TOAST_MAX_VISIBLE + 1; i += 1) {
			toasts.info(`toast ${i}`);
		}
		expect(toasts.items).toHaveLength(TOAST_MAX_VISIBLE);
		expect(toasts.items.some((item) => item.title === 'toast 0')).toBe(false);
		expect(toasts.items.at(-1)?.title).toBe(`toast ${TOAST_MAX_VISIBLE}`);
	});

	it('pauses the countdown on hover and restores the remainder on leave', () => {
		const id = toasts.info('hover me');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default / 2);

		toasts.pause(id);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default * 2);
		expect(toasts.items).toHaveLength(1);

		toasts.resume(id);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default / 2 - 1);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(1);
		expect(toasts.items).toHaveLength(0);
	});

	it('freezes the remaining time so a long pause never expires it', () => {
		const id = toasts.info('stale');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default - 100);
		toasts.pause(id);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default * 3);
		expect(toasts.items).toHaveLength(1);

		// Resume only owes the frozen remainder, not the elapsed pause.
		toasts.resume(id);
		vi.advanceTimersByTime(99);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(1);
		expect(toasts.items).toHaveLength(0);
	});

	it('ignores pause and resume for unknown or dismissed ids', () => {
		expect(() => toasts.pause(999)).not.toThrow();
		expect(() => toasts.resume(999)).not.toThrow();

		const id = toasts.info('gone soon');
		toasts.dismiss(id);
		expect(() => toasts.resume(id)).not.toThrow();
		expect(toasts.items).toHaveLength(0);
	});

	it('refresh keeps a paused toast paused with the new deadline', () => {
		const id = toasts.info('paused duplicate');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default / 2);
		toasts.pause(id);

		toasts.info('paused duplicate');
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default * 3);
		expect(toasts.items).toHaveLength(1);

		// Resume after the refresh only owes the refreshed timeout.
		toasts.resume(id);
		vi.advanceTimersByTime(TOAST_TIMEOUT_MS.default - 1);
		expect(toasts.items).toHaveLength(1);
		vi.advanceTimersByTime(1);
		expect(toasts.items).toHaveLength(0);
	});
});
