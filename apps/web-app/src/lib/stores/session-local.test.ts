import { describe, expect, it } from 'vitest';
import { SessionLocalState } from './session-local.svelte';

describe('SessionLocalState.touch', () => {
	it('keeps the recents identity when the id already heads the list', () => {
		const state = new SessionLocalState();
		state.touch('loop-a');
		const first = state.recentIds;
		state.touch('loop-a');
		expect(state.recentIds).toBe(first);
	});
});
