/**
 * Mock routes: conversation branch tree.
 *
 * The tree is a write surface even in preview, so every route mutates the
 * module state in `conversation-tree-state.ts`. Shapes mirror the server's
 * snake_case views consumed by `#lib/services/conversation-tree`.
 */

import type { MockRouter } from '../router';
import {
	TREE_PREVIEW_ABORT_PREFIX,
	TREE_PREVIEW_FAIL_PREFIX,
} from '#lib/fixtures/conversationTree';
import type { Anchor } from '#lib/chat/anchors';
import { createPreviewChatSession, removePreviewAgentLoop } from '#lib/fixtures/agentLoops';
import { mockError } from './fs';
import * as tree from '../conversation-tree-state';

type TurnBody = {
	message?: string;
	parent?: string;
	profile_id?: string;
};
type StepBody = {
	mode?: string;
	leaf?: string;
	node_id?: string;
	policy?: string;
};
type ContentBody = { text?: string; if_version?: number };
type InsertBody = {
	text?: string;
	premise?: boolean;
	label?: string;
	if_version?: number;
};
type ReparentBody = { new_parent?: string; if_version?: number };
type DetachBody = { node_id?: string; label?: string; if_version?: number };
type AttachBody = { graft_id?: string; parent?: string; if_version?: number };

function missing(sessionId: string) {
	return mockError(404, 'NOT_FOUND', `Tree session not found: ${sessionId}`);
}

/** Templates registered below; exported so the domain test can assert parity. */
export const CONVERSATION_TREE_ROUTES: Array<[string, string]> = [
	['POST', '/api/v1/chat/sessions'],
	['GET', '/api/v1/chat/sessions/{id}'],
	['DELETE', '/api/v1/chat/sessions/{id}'],
	['GET', '/api/v1/chat/sessions/{id}/path'],
	['GET', '/api/v1/chat/sessions/{id}/dirty'],
	['GET', '/api/v1/chat/sessions/{id}/stream'],
	['GET', '/api/v1/chat/sessions/{id}/grafts'],
	['POST', '/api/v1/chat/sessions/{id}/turns'],
	['POST', '/api/v1/chat/sessions/{id}/turns/{turn_id}/cancel'],
	['POST', '/api/v1/chat/sessions/{id}/step'],
	['POST', '/api/v1/chat/sessions/{id}/step/{job_id}/cancel'],
	['POST', '/api/v1/chat/sessions/{id}/leaf'],
	['POST', '/api/v1/chat/sessions/{id}/detach'],
	['POST', '/api/v1/chat/sessions/{id}/attach'],
	['DELETE', '/api/v1/chat/sessions/{id}/nodes/{node_id}'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/insert-before'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/splice'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reparent'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/content'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/edit'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/discard'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/restore'],
	['POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/acknowledge'],
	['POST', '/api/v1/chat/sessions/{id}/undo'],
	['POST', '/api/v1/chat/sessions/{id}/fork'],
	['GET', '/api/v1/chat/sessions/{id}/context-status'],
	['POST', '/api/v1/chat/sessions/{id}/cancel'],
	['GET', '/api/v1/chat/sessions/{id}/turn-stream'],
	['GET', '/api/v1/chat/sessions/{id}/anchors'],
	['POST', '/api/v1/chat/sessions/{id}/anchors'],
	['DELETE', '/api/v1/chat/sessions/{id}/anchors/{anchor_id}'],
];

export function registerConversationTree(router: MockRouter): void {
	router.on('POST', '/api/v1/chat/sessions', (_p, _q, body) => {
		const b = (body ?? {}) as { profile_id?: string };
		const created = tree.createSession(b.profile_id);
		createPreviewChatSession({
			id: created.session_id,
			title: 'New tree session',
			shape: 'tree',
			profileId: b.profile_id ?? null,
		});
		return created;
	});

	router.on('GET', '/api/v1/chat/sessions/{id}', (params, query) => {
		const leaf = typeof query.leaf === 'string' ? query.leaf : undefined;
		const snapshot = tree.snapshotFor(params.id, leaf);
		return snapshot ?? missing(params.id);
	});

	router.on('DELETE', '/api/v1/chat/sessions/{id}', (params) => {
		if (!tree.deleteSession(params.id)) return missing(params.id);
		removePreviewAgentLoop(params.id);
		return { deleted: true };
	});

	router.on('GET', '/api/v1/chat/sessions/{id}/path', (params, query) => {
		const leaf = typeof query.leaf === 'string' ? query.leaf : undefined;
		const path = tree.pathFor(params.id, leaf);
		return path ?? missing(params.id);
	});

	router.on('GET', '/api/v1/chat/sessions/{id}/dirty', (params, query) => {
		const leaf = typeof query.leaf === 'string' ? query.leaf : undefined;
		const dirty = tree.dirtyFor(params.id, leaf);
		return dirty ?? missing(params.id);
	});

	router.on('GET', '/api/v1/chat/sessions/{id}/grafts', (params) => {
		const pool = tree.poolFor(params.id);
		return pool ?? missing(params.id);
	});

	// The live stream is served by the fetch interceptor in `mock/stream.ts`;
	// this route only keeps a non-stream reader from falling through to a 404.
	router.on('GET', '/api/v1/chat/sessions/{id}/stream', (params) => {
		return tree.snapshotFor(params.id) ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/turns', (params, _q, body) => {
		const b = (body ?? {}) as TurnBody;
		if (!tree.hasSession(params.id)) return missing(params.id);
		const message = b.message ?? '';
		// Fixture-injected failures: the send never starts, which is what the
		// composer's preview fallback has to survive.
		if (message.startsWith(TREE_PREVIEW_FAIL_PREFIX)) {
			return mockError(
				500,
				'PREVIEW_TURN_REJECTED',
				'Preview turn rejected on purpose (fixture injection).',
			);
		}
		const handle = tree.appendTurn(params.id, message, b.parent, {
			fail: message.startsWith(TREE_PREVIEW_ABORT_PREFIX),
		});
		return handle ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/turns/{turn_id}/cancel', (params) => {
		return { cancelled: tree.cancelTurn(params.id, params.turn_id) };
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/step', (params, _q, body) => {
		const b = (body ?? {}) as StepBody;
		const handle = tree.startStep(params.id, b.mode ?? 'single', b.node_id);
		return handle ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/step/{job_id}/cancel', (params) => {
		return { cancelled: tree.cancelStep(params.id, params.job_id) };
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/leaf', (params, _q, body) => {
		const b = (body ?? {}) as { node_id?: string };
		const version = tree.setLeaf(params.id, b.node_id ?? '');
		return version === undefined ? missing(params.id) : { version };
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/detach', (params, _q, body) => {
		const b = (body ?? {}) as DetachBody;
		const result = tree.detach(params.id, b.node_id ?? '', b.label);
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/attach', (params, _q, body) => {
		const b = (body ?? {}) as AttachBody;
		const result = tree.attach(params.id, b.graft_id ?? '', b.parent ?? 'root');
		return result ?? missing(params.id);
	});

	router.on('DELETE', '/api/v1/chat/sessions/{id}/nodes/{node_id}', (params) => {
		const result = tree.deleteNode(params.id, params.node_id);
		return result ?? missing(params.id);
	});

	router.on(
		'POST',
		'/api/v1/chat/sessions/{id}/nodes/{node_id}/insert-before',
		(params, _q, body) => {
			const b = (body ?? {}) as InsertBody;
			const result = tree.insertBefore(
				params.id,
				params.node_id,
				b.text ?? '',
				b.premise === true,
				b.label,
			);
			return result ?? missing(params.id);
		},
	);

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/splice', (params) => {
		const result = tree.spliceNode(params.id, params.node_id);
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reparent', (params, _q, body) => {
		const b = (body ?? {}) as ReparentBody;
		const result = tree.reparentNode(params.id, params.node_id, b.new_parent ?? 'root');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/content', (params, _q, body) => {
		const b = (body ?? {}) as ContentBody;
		const result = tree.writeContent(params.id, params.node_id, b.text ?? '');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/edit', (params, _q, body) => {
		const b = (body ?? {}) as ContentBody;
		const result = tree.editBranch(params.id, params.node_id, b.text ?? '');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply', (params, _q, body) => {
		const b = (body ?? {}) as ContentBody;
		const result = tree.writeReply(params.id, params.node_id, b.text ?? '');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/discard', (params) => {
		const result = tree.setReplyState(params.id, params.node_id, 'discarded');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/restore', (params) => {
		const result = tree.setReplyState(params.id, params.node_id, 'kept');
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/nodes/{node_id}/acknowledge', (params) => {
		const result = tree.acknowledgeNode(params.id, params.node_id);
		return result ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/undo', (params) => {
		const result = tree.undo(params.id);
		return result ?? missing(params.id);
	});

	// Preview keeps no linear message store, so a fork cannot produce a real
	// copy. Answering 409 keeps the flow explicit instead of handing back an
	// empty session that looks forked but is not.
	router.on('POST', '/api/v1/chat/sessions/{id}/fork', (params) => {
		if (!tree.snapshotFor(params.id)) return missing(params.id);
		return mockError(409, 'CONFLICT', 'Preview cannot fork a chat session');
	});

	// Preview runs no turn driver, so the bounded-context report is disabled
	// and cancel/turn-stream are inert by construction.
	router.on('GET', '/api/v1/chat/sessions/{id}/context-status', (params) => {
		if (!tree.snapshotFor(params.id)) return missing(params.id);
		return {
			session_id: params.id,
			enabled: false,
			total_messages: 0,
			hidden_messages: 0,
			fitting_tail_len: 0,
			hot_tokens: 0,
			context_limit: 0,
			window_tokens: 0,
		};
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/cancel', (params) => {
		if (!tree.snapshotFor(params.id)) return missing(params.id);
		return { session_id: params.id, cancelled: false };
	});

	router.on('GET', '/api/v1/chat/sessions/{id}/turn-stream', (params) => {
		if (!tree.snapshotFor(params.id)) return missing(params.id);
		return mockError(410, 'GONE', 'Preview keeps no turn buffer; refresh the conversation instead');
	});

	// Preview anchors live in the preview state so they reset with the tree;
	// the fixtures seed one message-range and one node anchor.
	router.on('GET', '/api/v1/chat/sessions/{id}/anchors', (params) => {
		const list = tree.anchorsFor(params.id);
		return list ?? missing(params.id);
	});

	router.on('POST', '/api/v1/chat/sessions/{id}/anchors', (params, _q, body) => {
		if (!tree.hasSession(params.id)) return missing(params.id);
		const b = (body ?? {}) as Record<string, unknown>;
		const summary = typeof b.summary === 'string' ? b.summary.trim() : '';
		if (!summary) return mockError(400, 'INVALID', 'Preview anchors require a summary');
		const position: Anchor['position'] =
			typeof b.node_id === 'string' && b.node_id
				? { kind: 'treeNode', node_id: b.node_id }
				: { kind: 'messageRange', end_message_id: String(b.end_message_id ?? '') };
		const created = tree.addAnchor(params.id, {
			position,
			summary,
			author: typeof b.author === 'string' ? b.author : 'preview',
		});
		return created ?? missing(params.id);
	});

	router.on('DELETE', '/api/v1/chat/sessions/{id}/anchors/{anchor_id}', (params) => {
		if (!tree.hasSession(params.id)) return missing(params.id);
		return { deleted: tree.removeAnchor(params.id, params.anchor_id) };
	});
}
