/** Fixture SSE frames for preview streaming surfaces. */

import { beforeEach, describe, expect, it } from 'vitest';

import { TREE_PREVIEW_SESSION_ID } from '#lib/fixtures/conversationTree';
import {
	appendTurn,
	pendingTurnFor,
	resetConversationTreePreview,
	startStep,
} from './conversation-tree-state';
import { streamBodyFor } from './stream';

function frameTypes(body: ReturnType<typeof streamBodyFor>): string[] {
	return (
		body?.frames.map((frame) => frame.event || String((frame.data as { type?: string }).type)) ?? []
	);
}

describe('preview stream fixtures', () => {
	beforeEach(() => {
		resetConversationTreePreview();
	});

	it('answers a linear chat turn with protocol frames', () => {
		const body = streamBodyFor('POST', '/api/v1/chat/stream', { message: 'hello' });
		expect(body).not.toBeNull();
		expect(frameTypes(body)).toContain('llm_delta');
		expect(frameTypes(body)).toContain('completed');
		expect(body?.holdOpen).toBe(false);
	});

	it('answers a tree session with a snapshot and a finalized turn', () => {
		const idle = streamBodyFor(
			'GET',
			`/api/v1/chat/sessions/${TREE_PREVIEW_SESSION_ID}/stream`,
			undefined,
		);
		expect(idle?.frames[0].event).toBe('session.snapshot');
		expect(idle?.holdOpen).toBe(true);

		const handle = appendTurn(TREE_PREVIEW_SESSION_ID, 'A new preview turn');
		expect(handle).toBeDefined();
		const busy = streamBodyFor(
			'GET',
			`/api/v1/chat/sessions/${TREE_PREVIEW_SESSION_ID}/stream`,
			undefined,
		);
		expect(frameTypes(busy)).toContain('turn.started');
		expect(frameTypes(busy)).toContain('turn.completed');
		expect(pendingTurnFor(TREE_PREVIEW_SESSION_ID)).toBeUndefined();
	});

	it('answers a step job with progress frames', () => {
		startStep(TREE_PREVIEW_SESSION_ID, 'single', 'node-3');
		const body = streamBodyFor(
			'GET',
			`/api/v1/chat/sessions/${TREE_PREVIEW_SESSION_ID}/stream`,
			undefined,
		);
		expect(frameTypes(body)).toContain('step.started');
		expect(frameTypes(body)).toContain('step.completed');
	});

	it('leaves unknown paths to the real transport', () => {
		expect(streamBodyFor('POST', '/api/v1/unknown', {})).toBeNull();
		expect(streamBodyFor('GET', '/api/v1/health', undefined)).toBeNull();
	});
});
