import { describe, expect, it } from 'vitest';
import { encodeEventTypes } from './sse';

describe('SSE event type filter', () => {
	it('joins canonical names for the query parameter', () => {
		expect(encodeEventTypes(['WORKFLOW_DEBUG_BREAKPOINT_HIT', 'WORKFLOW_DEBUG_RESUMED'])).toBe(
			'WORKFLOW_DEBUG_BREAKPOINT_HIT,WORKFLOW_DEBUG_RESUMED',
		);
	});

	it('omits the parameter when no types are requested', () => {
		expect(encodeEventTypes(undefined)).toBeUndefined();
		expect(encodeEventTypes([])).toBeUndefined();
	});
});
