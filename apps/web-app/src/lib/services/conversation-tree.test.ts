import { describe, expect, it } from 'vitest';
import { decodeTreeEvent } from './conversation-tree';

describe('decodeTreeEvent', () => {
	it('decodes a dirty frame with the full stale list', () => {
		const event = decodeTreeEvent('dirty.changed', {
			version: 7,
			total: 2,
			other_branches: 1,
			nodes: [
				{ node_id: 'n-1', index: 0 },
				{ node_id: 'n-2', index: 3 },
			],
		});
		expect(event).toEqual({
			kind: 'dirty.changed',
			version: 7,
			entries: [
				{ node_id: 'n-1', index: 0 },
				{ node_id: 'n-2', index: 3 },
			],
			otherBranches: 1,
		});
	});

	it('drops malformed entries instead of failing the frame', () => {
		const event = decodeTreeEvent('dirty.changed', {
			version: 2,
			nodes: [{ node_id: 'n-1', index: 0 }, { node_id: 42 }, null],
		});
		expect(event).toMatchObject({ kind: 'dirty.changed', version: 2 });
		expect(event && 'entries' in event ? event.entries : null).toEqual([
			{ node_id: 'n-1', index: 0 },
		]);
	});

	it('reports a missing stale list as null so the caller refetches', () => {
		const event = decodeTreeEvent('dirty.changed', { version: 3 });
		expect(event).toMatchObject({ kind: 'dirty.changed', entries: null, otherBranches: 0 });
	});

	it('rejects a dirty frame without a version', () => {
		expect(decodeTreeEvent('dirty.changed', { total: 1 })).toBeNull();
	});

	it('decodes a structure change with its optional node', () => {
		expect(decodeTreeEvent('tree.changed', { version: 4, change: 'reply_settled' })).toEqual({
			kind: 'tree.changed',
			version: 4,
			change: 'reply_settled',
		});
		expect(
			decodeTreeEvent('tree.changed', { version: 5, change: 'detach', node_id: 'n-9' }),
		).toMatchObject({ kind: 'tree.changed', nodeId: 'n-9' });
	});

	it('returns null for an unknown frame name', () => {
		expect(decodeTreeEvent('session.unknown', { version: 1 })).toBeNull();
	});

	it('decodes a tool frame with the full detail payload', () => {
		const event = decodeTreeEvent('turn.tool', {
			turn_id: 't-1',
			node_id: 'n-1',
			tool_name: 'echo_tool',
			call_id: 'c-1',
			success: true,
			input: { key: 'value' },
			output: { echo: 'value' },
			duration_ms: 42,
		});
		expect(event).toEqual({
			kind: 'turn.tool',
			tool: {
				turnId: 't-1',
				nodeId: 'n-1',
				toolName: 'echo_tool',
				callId: 'c-1',
				success: true,
				input: { key: 'value' },
				output: { echo: 'value' },
				durationMs: 42,
			},
		});
	});

	it('decodes a failed tool frame with its error text and truncation marker', () => {
		const event = decodeTreeEvent('turn.tool', {
			turn_id: 't-2',
			node_id: 'n-1',
			tool_name: 'shell',
			call_id: 'c-2',
			success: false,
			error: 'boom',
			duration_ms: 12,
			truncated: true,
		});
		expect(event).toMatchObject({
			kind: 'turn.tool',
			tool: { success: false, error: 'boom', durationMs: 12, truncated: true },
		});
	});

	it('keeps a five-field tool frame decodable without the detail fields', () => {
		const event = decodeTreeEvent('turn.tool', {
			turn_id: 't-3',
			node_id: 'n-2',
			tool_name: 'list',
			call_id: 'c-3',
			success: true,
		});
		expect(event).toEqual({
			kind: 'turn.tool',
			tool: {
				turnId: 't-3',
				nodeId: 'n-2',
				toolName: 'list',
				callId: 'c-3',
				success: true,
			},
		});
	});

	it('rejects a tool frame with a malformed base field', () => {
		expect(
			decodeTreeEvent('turn.tool', {
				turn_id: 't-4',
				node_id: 'n-1',
				tool_name: 'echo_tool',
				call_id: 'c-4',
				success: 'yes',
				duration_ms: 10,
			}),
		).toBeNull();
	});

	it('carries the retry wait hint on a session error frame', () => {
		const event = decodeTreeEvent('session.error', {
			message: 'rate limited',
			retryAfterMs: 4000,
		});
		expect(event).toEqual({ kind: 'error', message: 'rate limited', retryAfterMs: 4000 });
	});

	it('reports a null wait hint when the failure carries none', () => {
		expect(decodeTreeEvent('session.error', { message: 'dropped' })).toEqual({
			kind: 'error',
			message: 'dropped',
			retryAfterMs: null,
		});
		expect(decodeTreeEvent('session.error', { retryAfterMs: 'soon' })).toMatchObject({
			message: 'Tree session stream failed',
			retryAfterMs: null,
		});
	});
});
