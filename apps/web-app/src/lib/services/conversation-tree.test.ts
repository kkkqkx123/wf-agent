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
});
