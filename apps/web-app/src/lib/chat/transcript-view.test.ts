import { describe, expect, it } from 'vitest';
import { anchorMarks, linearTranscriptView, treeTranscriptView } from './transcript-view';
import type { Anchor } from '#lib/chat/anchors';
import type { TreePathEntry } from '#lib/services/conversation-tree';
import type { LoopMessage } from '#lib/types/models';

function message(id: string, role: LoopMessage['role'] = 'user'): LoopMessage {
	return {
		id,
		role,
		content: id,
		createdAt: new Date(0).toISOString(),
		tokens: null,
		toolName: null,
		thinking: null,
	};
}

function entry(nodeId: string, messageId: string, role: TreePathEntry['role']): TreePathEntry {
	return {
		node_id: nodeId,
		message: { id: messageId, role, content: messageId },
		role,
		retained: true,
		dirty: false,
	};
}

function anchor(id: string, position: Anchor['position']): Anchor {
	return { id, position, summary: id, author: 'user', created_at: 0 };
}

describe('linearTranscriptView', () => {
	it('maps the message list straight onto the branch position', () => {
		const messages = [message('m-1'), message('m-2', 'assistant')];
		const view = linearTranscriptView({ messages, contextHidden: 2 });
		expect(view.kind).toBe('linear');
		expect(view.messages).toBe(messages);
		expect(view.branch).toMatchObject({ kind: 'linear', depth: 2, siblingCount: 1 });
		expect(view.contextHidden).toBe(2);
		expect(view.empty).toBe(false);
	});

	it('is empty only without messages, loading and error', () => {
		expect(linearTranscriptView({ messages: [] }).empty).toBe(true);
		expect(linearTranscriptView({ messages: [], loading: true }).empty).toBe(false);
		expect(linearTranscriptView({ messages: [], error: 'boom' }).empty).toBe(false);
	});

	it('marks the message an anchor folds through as shown and every message as creatable', () => {
		const messages = [message('m-1'), message('m-2')];
		const anchors = [anchor('a-1', { kind: 'messageRange', end_message_id: 'm-2' })];
		const view = linearTranscriptView({ messages, anchors });
		expect(view.anchors.shown.get('m-2')?.id).toBe('a-1');
		expect(view.anchors.shown.has('m-1')).toBe(false);
		expect(view.anchors.creatable.get('m-1')).toEqual({ kind: 'message', id: 'm-1' });
	});
});

describe('treeTranscriptView', () => {
	const path = [entry('n-1', 'm-1', 'user'), entry('n-1', 'm-2', 'reply')];

	it('carries the branch position of the projected leaf', () => {
		const view = treeTranscriptView({
			messages: [message('m-1'), message('m-2', 'assistant')],
			path,
			leafId: 'n-1',
			depth: 2,
			siblingCount: 0,
		});
		expect(view.branch).toMatchObject({ kind: 'tree', leafId: 'n-1', depth: 2, siblingCount: 1 });
	});

	it('marks a node anchor on the reply row and exposes node targets for both rows', () => {
		const anchors = [anchor('a-1', { kind: 'treeNode', node_id: 'n-1' })];
		const marks = anchorMarks('tree', anchors, path, ['m-1', 'm-2']);
		expect(marks.shown.get('m-2')?.id).toBe('a-1');
		expect(marks.shown.has('m-1')).toBe(false);
		expect(marks.creatable.get('m-1')).toEqual({ kind: 'node', id: 'n-1' });
		expect(marks.creatable.get('m-2')).toEqual({ kind: 'node', id: 'n-1' });
	});

	it('ignores anchors of another position kind', () => {
		const anchors = [anchor('a-1', { kind: 'messageRange', end_message_id: 'm-2' })];
		expect(anchorMarks('tree', anchors, path, ['m-1', 'm-2']).shown.size).toBe(0);
	});
});
