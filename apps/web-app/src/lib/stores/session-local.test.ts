import { describe, expect, it } from 'vitest';
import type { OutgoingMessage } from '#lib/types/models';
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

describe('SessionLocalState.draftQueue', () => {
	const message: OutgoingMessage = { text: 'hello', attachments: [], images: [] };

	it('round-trips queued messages per session id', () => {
		const state = new SessionLocalState();
		expect(state.draftQueue('loop-a')).toEqual([]);
		state.setDraftQueue('loop-a', [message]);
		expect(state.draftQueue('loop-a')).toEqual([message]);
		// Another session's queue stays empty: the store is keyed per id.
		expect(state.draftQueue('loop-b')).toEqual([]);
	});

	it('drops the record when the queue empties', () => {
		const state = new SessionLocalState();
		state.setDraftQueue('loop-a', [message]);
		state.setDraftQueue('loop-a', []);
		expect(state.draftQueue('loop-a')).toEqual([]);
	});
});
