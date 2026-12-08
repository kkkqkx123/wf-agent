/**
 * Mock routes: conversation branch tree.
 *
 * The tree is a write surface even in preview, so every route mutates the
 * module state in `conversation-tree-state.ts`. Shapes mirror the server's
 * snake_case views consumed by `#lib/services/conversation-tree`.
 */

import type { MockRouter } from '../router';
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
];

export function registerConversationTree(router: MockRouter): void {
	router.on('POST', '/api/v1/chat/sessions', (_p, _q, body) => {
		const b = (body ?? {}) as { profile_id?: string };
		return tree.createSession(b.profile_id);
	});

	router.on('GET', '/api/v1/chat/sessions/{id}', (params, query) => {
		const leaf = typeof query.leaf === 'string' ? query.leaf : undefined;
		const snapshot = tree.snapshotFor(params.id, leaf);
		return snapshot ?? missing(params.id);
	});

	router.on('DELETE', '/api/v1/chat/sessions/{id}', (params) => {
		if (!tree.deleteSession(params.id)) return missing(params.id);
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
		const handle = tree.appendTurn(params.id, b.message ?? '', b.parent);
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
}
