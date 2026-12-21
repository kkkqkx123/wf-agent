import { afterEach, describe, expect, it } from 'vitest';
import {
	acquireOverlay,
	isTopOverlay,
	overlayDepth,
	releaseOverlay,
	resetOverlayStack,
} from './overlay-stack';

afterEach(() => {
	resetOverlayStack();
});

describe('overlay stack', () => {
	it('tracks open layers and only exposes the latest as top', () => {
		acquireOverlay('first');
		acquireOverlay('second');
		expect(overlayDepth()).toBe(2);
		expect(isTopOverlay('second')).toBe(true);
		expect(isTopOverlay('first')).toBe(false);
	});

	it('ignores duplicate acquires for the same overlay', () => {
		acquireOverlay('only');
		acquireOverlay('only');
		expect(overlayDepth()).toBe(1);
	});

	it('returns to the previous layer after the top one closes', () => {
		acquireOverlay('first');
		acquireOverlay('second');
		releaseOverlay('second');
		expect(overlayDepth()).toBe(1);
		expect(isTopOverlay('first')).toBe(true);
	});

	it('is empty after every layer is released', () => {
		acquireOverlay('first');
		releaseOverlay('first');
		expect(overlayDepth()).toBe(0);
		expect(isTopOverlay('first')).toBe(false);
		releaseOverlay('missing');
		expect(overlayDepth()).toBe(0);
	});
});
