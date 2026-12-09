import type { Anchor } from '#lib/chat/anchors';
import type { TreePathEntry } from '#lib/services/conversation-tree';
import type { LoopMessage } from '#lib/types/models';

/** Unified read model of one transcript.
 *
 * Both shapes project onto the same fields, so the transcript component never
 * branches on the view kind while rendering rows; only the live tail differs.
 */

/** Where an anchor may be created for one rendered message. */
export type AnchorTarget = { kind: 'message'; id: string } | { kind: 'node'; id: string };

export interface AnchorMarks {
	/** Anchor already folding through a message, keyed by message id. */
	shown: Map<string, Anchor>;
	/** Anchor creation target, keyed by message id. */
	creatable: Map<string, AnchorTarget>;
}

/** Position of the rendered path inside its branch. */
export interface BranchInfo {
	kind: 'linear' | 'tree';
	leafId: string | null;
	depth: number;
	siblingCount: number;
}

export interface TranscriptView {
	kind: 'linear' | 'tree';
	messages: LoopMessage[];
	branch: BranchInfo;
	/** Messages the prompt budget hid, for the notice above the transcript. */
	contextHidden: number;
	loading: boolean;
	error: string;
	/** True when there is nothing to show and nothing failed. */
	empty: boolean;
	anchors: AnchorMarks;
}

export interface TreePathRow {
	entry: TreePathEntry;
}

/** Node id behind one rendered tree message, from its projected path. */
function treeNodeOfRole(
	path: readonly TreePathEntry[],
	role: 'user' | 'reply',
): Map<string, string> {
	const map = new Map<string, string>();
	for (const entry of path) {
		if (entry.role !== role) continue;
		const id = entry.message && typeof entry.message.id === 'string' ? entry.message.id : '';
		if (id) map.set(id, entry.node_id);
	}
	return map;
}

/**
 * Anchor marks of one transcript.
 *
 * Linear anchors fold through a message range, so the end message carries the
 * mark and every message can host a new anchor. Tree anchors fold a node, so
 * the mark rides the node's reply row and a new anchor targets the node behind
 * either the prompt or the reply row.
 */
export function anchorMarks(
	kind: 'linear' | 'tree',
	anchors: readonly Anchor[],
	path: readonly TreePathEntry[],
	messageIds: readonly string[],
): AnchorMarks {
	const shown = new Map<string, Anchor>();
	const creatable = new Map<string, AnchorTarget>();
	if (kind === 'linear') {
		for (const anchor of anchors) {
			if (anchor.position.kind === 'messageRange') {
				shown.set(anchor.position.end_message_id, anchor);
			}
		}
		for (const messageId of messageIds)
			creatable.set(messageId, { kind: 'message', id: messageId });
		return { shown, creatable };
	}
	const replyNodes = treeNodeOfRole(path, 'reply');
	const promptNodes = treeNodeOfRole(path, 'user');
	for (const [messageId, nodeId] of replyNodes)
		creatable.set(messageId, { kind: 'node', id: nodeId });
	for (const [messageId, nodeId] of promptNodes)
		creatable.set(messageId, { kind: 'node', id: nodeId });
	for (const anchor of anchors) {
		if (anchor.position.kind !== 'treeNode') continue;
		const nodeId = anchor.position.node_id;
		for (const [messageId, targetNode] of replyNodes) {
			if (targetNode === nodeId) {
				shown.set(messageId, anchor);
				break;
			}
		}
	}
	return { shown, creatable };
}

export interface LinearTranscriptInput {
	messages: LoopMessage[];
	loading?: boolean;
	error?: string;
	contextHidden?: number;
	anchors?: readonly Anchor[];
}

/** Linear projection: the stored message list is already the read model. */
export function linearTranscriptView(input: LinearTranscriptInput): TranscriptView {
	const loading = input.loading ?? false;
	const error = input.error ?? '';
	const messages = input.messages;
	const branch: BranchInfo = {
		kind: 'linear',
		leafId: null,
		depth: messages.length,
		siblingCount: 1,
	};
	return {
		kind: 'linear',
		messages,
		branch,
		contextHidden: Math.max(0, input.contextHidden ?? 0),
		loading,
		error,
		empty: messages.length === 0 && !loading && error === '',
		anchors: anchorMarks(
			'linear',
			input.anchors ?? [],
			[],
			messages.map((message) => message.id),
		),
	};
}

export interface TreeTranscriptInput {
	messages: LoopMessage[];
	path: readonly TreePathEntry[];
	leafId: string | null;
	depth: number;
	siblingCount: number;
	loading?: boolean;
	error?: string;
	contextHidden?: number;
	anchors?: readonly Anchor[];
}

/** Tree projection: one projected path plus the branch position of its leaf. */
export function treeTranscriptView(input: TreeTranscriptInput): TranscriptView {
	const loading = input.loading ?? false;
	const error = input.error ?? '';
	const messages = input.messages;
	const branch: BranchInfo = {
		kind: 'tree',
		leafId: input.leafId,
		depth: input.depth,
		siblingCount: Math.max(1, input.siblingCount),
	};
	return {
		kind: 'tree',
		messages,
		branch,
		contextHidden: Math.max(0, input.contextHidden ?? 0),
		loading,
		error,
		empty: messages.length === 0 && !loading && error === '',
		anchors: anchorMarks(
			'tree',
			input.anchors ?? [],
			input.path,
			messages.map((message) => message.id),
		),
	};
}
