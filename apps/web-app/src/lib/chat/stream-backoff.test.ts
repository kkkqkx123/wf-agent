import { describe, expect, it } from 'vitest';
import { RECONNECT_BASE_MS, RECONNECT_MAX_MS, reconnectDelay } from './stream-backoff';

const middle = (): number => 0.5;

describe('reconnectDelay', () => {
	it('starts at the base delay', () => {
		expect(reconnectDelay(0, middle)).toBe(RECONNECT_BASE_MS);
	});

	it('doubles per attempt', () => {
		expect(reconnectDelay(1, middle)).toBe(RECONNECT_BASE_MS * 2);
		expect(reconnectDelay(3, middle)).toBe(RECONNECT_BASE_MS * 8);
	});

	it('never exceeds the cap, even with jitter or a huge attempt count', () => {
		expect(reconnectDelay(64, middle)).toBe(RECONNECT_MAX_MS);
		expect(reconnectDelay(2, () => 1)).toBeLessThanOrEqual(RECONNECT_MAX_MS);
	});

	it('keeps jitter inside a bounded spread around the raw delay', () => {
		const low = reconnectDelay(1, () => 0);
		const high = reconnectDelay(1, () => 1);
		expect(low).toBeGreaterThanOrEqual(RECONNECT_BASE_MS);
		expect(high).toBeLessThanOrEqual(RECONNECT_MAX_MS);
		expect(low).toBeLessThan(high);
	});

	it('treats a negative attempt as the first retry', () => {
		expect(reconnectDelay(-1, middle)).toBe(RECONNECT_BASE_MS);
	});

	it('honors a server retry hint over the backoff curve', () => {
		expect(reconnectDelay(6, middle, 9000)).toBe(9000);
		// The hint wins even when the curve would wait longer.
		expect(reconnectDelay(64, middle, 5000)).toBe(5000);
	});

	it('clamps a server hint to the base delay and the cap', () => {
		expect(reconnectDelay(0, middle, 100)).toBe(RECONNECT_BASE_MS);
		expect(reconnectDelay(0, middle, 600_000)).toBe(RECONNECT_MAX_MS);
	});

	it('ignores absent or malformed server hints', () => {
		expect(reconnectDelay(0, middle, null)).toBe(RECONNECT_BASE_MS);
		expect(reconnectDelay(0, middle, undefined)).toBe(RECONNECT_BASE_MS);
		expect(reconnectDelay(0, middle, Number.NaN)).toBe(RECONNECT_BASE_MS);
	});
});
