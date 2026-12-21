import { describe, expect, it } from 'vitest';
import { reasoningDurationSeconds } from './reasoning-timing';

describe('reasoningDurationSeconds', () => {
	it('returns null when a boundary is missing', () => {
		expect(reasoningDurationSeconds(null, 1000)).toBeNull();
		expect(reasoningDurationSeconds(1000, null)).toBeNull();
	});

	it('returns null for an inverted range', () => {
		expect(reasoningDurationSeconds(2000, 1000)).toBeNull();
	});

	it('rounds up to whole seconds with a floor of one', () => {
		expect(reasoningDurationSeconds(1000, 1100)).toBe(1);
		expect(reasoningDurationSeconds(1000, 2249)).toBe(2);
		expect(reasoningDurationSeconds(1000, 3000)).toBe(2);
	});
});
