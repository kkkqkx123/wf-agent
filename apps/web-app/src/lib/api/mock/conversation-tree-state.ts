/**
 * Mutable preview state for one conversation tree.
 *
 * Preview has no backend, but the tree UI is a write surface: creating a
 * session, sending a turn, stepping and surgery all read back the snapshot.
 * Keeping the state here (rather than in the route module) lets the fetch-based
 * session stream finalize the same turn the POST created.
 */

import {
	PREVIEW_TREE_REPLY,
	TREE_PREVIEW_EPOCH,
	TREE_PREVIEW_SESSION_ID,
	conversationTreeAnchors,
	conversationTreeBranches,
	conversationTreeSnapshot,
} from '#lib/fixtures/conversationTree';
import type { Anchor } from '#lib/chat/anchors';
import type {
	TreeDirtyList,
	TreePathEntry,
	TreePoolView,
	TreeSnapshot,
	TreeNodeView,
} from '#lib/services/conversation-tree';

export interface PreviewPendingTurn {
	turnId: string;
	nodeId: string;
	text: string;
	userMessageId: string;
	replyMessageId: string;
	/** Mirrors a backend turn that dies mid-flight instead of answering. */
	fail?: boolean;
}

export interface PreviewPendingStep {
	jobId: string;
	mode: string;
	plan: string[];
}

const snapshots = new Map<string, TreeSnapshot>();
const paths = new Map<string, TreePathEntry[]>();
const pendingTurns = new Map<string, PreviewPendingTurn>();
const pendingSteps = new Map<string, PreviewPendingStep>();
/** Folding anchors per session; seeded so both shapes have something to show. */
const anchors = new Map<string, Anchor[]>();
let nextNode = 1;

function clone<T>(value: T): T {
	return structuredClone(value);
}

function pathKey(sessionId: string, leaf: string | undefined): string {
	return `${sessionId}:${leaf ?? ''}`;
}

/** Re-seed the module state; tests call this between cases. */
export function resetConversationTreePreview(): void {
	snapshots.clear();
	paths.clear();
	pendingTurns.clear();
	pendingSteps.clear();
	anchors.clear();
	nextNode = 1;
	snapshots.set(TREE_PREVIEW_SESSION_ID, clone(conversationTreeSnapshot));
	for (const [leaf, path] of Object.entries(conversationTreeBranches)) {
		paths.set(pathKey(TREE_PREVIEW_SESSION_ID, leaf), clone(path));
	}
	paths.set(pathKey(TREE_PREVIEW_SESSION_ID, ''), clone(conversationTreeBranches['node-3'] ?? []));
	anchors.set(TREE_PREVIEW_SESSION_ID, clone(conversationTreeAnchors));
}

resetConversationTreePreview();

function withSnapshot<T>(sessionId: string, mutate: (snapshot: TreeSnapshot) => T): T | undefined {
	const current = snapshots.get(sessionId);
	if (!current) return undefined;
	const next = clone(current);
	const result = mutate(next);
	next.version += 1;
	snapshots.set(sessionId, next);
	return result;
}

function changeOf(snapshot: TreeSnapshot): { version: number; dirty: number; restale: string[] } {
	return { version: snapshot.version, dirty: snapshot.dirty.entries.length, restale: [] };
}

export function snapshotFor(sessionId: string, leaf?: string): TreeSnapshot | undefined {
	const snapshot = snapshots.get(sessionId);
	if (!snapshot) return undefined;
	const next = clone(snapshot);
	if (leaf && next.nodes.some((node) => node.id === leaf)) next.active_leaf = leaf;
	return next;
}

export function pathFor(sessionId: string, leaf?: string): TreePathEntry[] | undefined {
	if (!snapshots.has(sessionId)) return undefined;
	const snapshot = snapshots.get(sessionId);
	const target = leaf ?? snapshot?.active_leaf ?? '';
	const stored = paths.get(pathKey(sessionId, target));
	if (stored) return clone(stored);
	// Never answer another branch's path: a preview leaf without messages is
	// empty, not the active branch wearing a different id.
	const seeded = conversationTreeBranches[target];
	if (sessionId === TREE_PREVIEW_SESSION_ID && seeded) return clone(seeded);
	return [];
}

/**
 * Wire shape of a `dirty.changed` frame.
 *
 * The backend publishes the whole stale list (`nodes`), not just a count, so
 * the client repaints badges without re-reading the snapshot. Preview has to
 * send the same fields or that local repaint path never runs.
 */
export function dirtyPayloadFor(
	sessionId: string,
	leaf?: string,
): {
	version: number;
	total: number;
	other_branches: number;
	nodes: TreeDirtyList['entries'];
} | null {
	const snapshot = snapshotFor(sessionId, leaf);
	if (!snapshot) return null;
	return {
		version: snapshot.version,
		total: snapshot.dirty.entries.length,
		other_branches: snapshot.dirty.other_branches ?? 0,
		nodes: snapshot.dirty.entries,
	};
}

export function dirtyFor(sessionId: string, leaf?: string): TreeDirtyList | undefined {
	const snapshot = snapshotFor(sessionId, leaf);
	return snapshot ? snapshot.dirty : undefined;
}

export function poolFor(sessionId: string): TreePoolView[] | undefined {
	const snapshot = snapshots.get(sessionId);
	return snapshot ? clone(snapshot.pool) : undefined;
}

export function hasSession(sessionId: string): boolean {
	return snapshots.has(sessionId);
}

export function anchorsFor(sessionId: string): Anchor[] | undefined {
	if (!snapshots.has(sessionId)) return undefined;
	return clone(anchors.get(sessionId) ?? []);
}

export function addAnchor(
	sessionId: string,
	anchor: Omit<Anchor, 'id' | 'created_at'>,
): Anchor | undefined {
	if (!snapshots.has(sessionId)) return undefined;
	const created: Anchor = {
		...anchor,
		id: `preview-anchor-${Date.now()}-${(anchors.get(sessionId) ?? []).length}`,
		created_at: Date.now(),
	};
	const list = anchors.get(sessionId) ?? [];
	list.push(created);
	anchors.set(sessionId, list);
	return clone(created);
}

export function removeAnchor(sessionId: string, anchorId: string): boolean {
	const list = anchors.get(sessionId) ?? [];
	const kept = list.filter((anchor) => anchor.id !== anchorId);
	anchors.set(sessionId, kept);
	return kept.length !== list.length;
}

export function createSession(profileId?: string): {
	session_id: string;
	tree_id: string;
	version: number;
} {
	const id = `tree-preview-${snapshots.size + 1}`;
	const snapshot: TreeSnapshot = {
		session_id: id,
		tree_id: `tree-${id}`,
		version: 1,
		...(profileId ? { profile_id: profileId } : {}),
		dirty: { entries: [], other_branches: 0 },
		nodes: [],
		pool: [],
	};
	snapshots.set(id, snapshot);
	paths.set(pathKey(id, ''), []);
	return { session_id: id, tree_id: snapshot.tree_id, version: snapshot.version };
}

export function deleteSession(sessionId: string): boolean {
	if (!snapshots.delete(sessionId)) return false;
	pendingTurns.delete(sessionId);
	pendingSteps.delete(sessionId);
	anchors.delete(sessionId);
	for (const key of [...paths.keys()]) {
		if (key.startsWith(`${sessionId}:`)) paths.delete(key);
	}
	return true;
}

export function pendingTurnFor(sessionId: string): PreviewPendingTurn | undefined {
	return pendingTurns.get(sessionId);
}

export function appendTurn(
	sessionId: string,
	text: string,
	parent?: string,
	options?: { fail?: boolean },
): { turn_id: string; node_id: string; parent: string; version: number } | undefined {
	const snapshot = snapshots.get(sessionId);
	if (!snapshot) return undefined;
	const index = nextNode++;
	const nodeId = `node-preview-${index}`;
	const userMessageId = `tree-msg-preview-${index}`;
	const replyMessageId = `tree-msg-preview-${index}-reply`;
	const turnId = `turn-preview-${index}`;
	const parentId = parent && snapshot.nodes.some((node) => node.id === parent) ? parent : 'root';
	const now = TREE_PREVIEW_EPOCH + index * 1000;
	const node: TreeNodeView = {
		id: nodeId,
		parent: parentId,
		ordinal: snapshot.nodes.filter((item) => item.parent === parentId).length + 1,
		kind: 'turn',
		user_message_id: userMessageId,
		label: text.slice(0, 40),
		reply: {
			state: 'pending',
			message_id: replyMessageId,
			based_on_version: snapshot.version,
			origin: 'model',
			acknowledged: false,
			model_drift: false,
			superseded: [],
		},
		deleted: false,
		dirty: false,
		base_version: snapshot.version,
		created_at: now,
		updated_at: now,
	};
	const next = clone(snapshot);
	next.nodes.push(node);
	next.active_leaf = nodeId;
	next.version += 1;
	next.inflight = { turn_id: turnId, node_id: nodeId, text: '', reasoning: '' };
	snapshots.set(sessionId, next);

	const basePath = parentId === 'root' ? [] : (pathFor(sessionId, parentId) ?? []);
	const baseFiltered = basePath.filter((entry) => entry.role === 'user' || entry.role === 'reply');
	paths.set(pathKey(sessionId, nodeId), [
		...baseFiltered,
		{
			node_id: nodeId,
			message: { id: userMessageId, role: 'user', content: text, timestamp: now },
			role: 'user',
			retained: true,
			dirty: false,
		},
	]);
	pendingTurns.set(sessionId, {
		turnId,
		nodeId,
		text,
		userMessageId,
		replyMessageId,
		...(options?.fail ? { fail: true } : {}),
	});
	return { turn_id: turnId, node_id: nodeId, parent: parentId, version: next.version };
}

/** Kill an in-flight turn the way a backend failure would: no reply arrives. */
export function failTurn(sessionId: string, turnId: string): boolean {
	const pending = pendingTurns.get(sessionId);
	if (!pending || pending.turnId !== turnId) return false;
	withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === pending.nodeId);
		if (node?.reply) node.reply.state = 'failed';
		snapshot.inflight = undefined;
	});
	pendingTurns.delete(sessionId);
	return true;
}

export function finishTurn(sessionId: string, turnId: string, answer: string): void {
	const pending = pendingTurns.get(sessionId);
	if (!pending || pending.turnId !== turnId) return;
	withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === pending.nodeId);
		if (node?.reply) {
			node.reply.state = 'kept';
			node.reply.based_on_version = snapshot.version;
		}
		snapshot.inflight = undefined;
		snapshot.active_leaf = pending.nodeId;
		const current = paths.get(pathKey(sessionId, pending.nodeId)) ?? [];
		current.push({
			node_id: pending.nodeId,
			message: {
				id: pending.replyMessageId,
				role: 'assistant',
				content: answer,
				timestamp: Date.now(),
			},
			role: 'reply',
			retained: true,
			dirty: false,
		});
		paths.set(pathKey(sessionId, pending.nodeId), current);
	});
	pendingTurns.delete(sessionId);
}

export function cancelTurn(sessionId: string, turnId: string): boolean {
	const pending = pendingTurns.get(sessionId);
	if (!pending || pending.turnId !== turnId) return false;
	withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === pending.nodeId);
		if (node?.reply) node.reply.state = 'interrupted';
		snapshot.inflight = undefined;
	});
	pendingTurns.delete(sessionId);
	return true;
}

export function previewAnswerFor(pending: PreviewPendingTurn): string {
	return `${PREVIEW_TREE_REPLY}\n\nRe: ${pending.text}`;
}

export function setLeaf(sessionId: string, nodeId: string): number | undefined {
	return withSnapshot(sessionId, (snapshot) => {
		if (snapshot.nodes.some((node) => node.id === nodeId)) snapshot.active_leaf = nodeId;
		return snapshot.version;
	});
}

export function deleteNode(sessionId: string, nodeId: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const doomed = new Set([nodeId]);
		let grew = true;
		while (grew) {
			grew = false;
			for (const node of snapshot.nodes) {
				if (!doomed.has(node.id) && doomed.has(node.parent)) {
					doomed.add(node.id);
					grew = true;
				}
			}
		}
		for (const node of snapshot.nodes) {
			if (doomed.has(node.id)) node.deleted = true;
		}
		if (snapshot.active_leaf && doomed.has(snapshot.active_leaf)) snapshot.active_leaf = undefined;
		const result = changeOf(snapshot);
		return result;
	});
}

export function insertBefore(
	sessionId: string,
	nodeId: string,
	text: string,
	premise: boolean,
	label?: string,
) {
	return withSnapshot(sessionId, (snapshot) => {
		const target = snapshot.nodes.find((node) => node.id === nodeId);
		const parent = target?.parent ?? 'root';
		const index = nextNode++;
		const newId = `node-preview-${index}`;
		const now = TREE_PREVIEW_EPOCH + index * 1000;
		snapshot.nodes.push({
			id: newId,
			parent,
			ordinal: (target?.ordinal ?? 0) + 1,
			kind: premise ? 'premise' : 'turn',
			user_message_id: `tree-msg-preview-${index}`,
			...(label ? { label } : {}),
			deleted: false,
			dirty: false,
			base_version: snapshot.version,
			created_at: now,
			updated_at: now,
		});
		return { node_id: newId, version: snapshot.version };
	});
}

export function spliceNode(sessionId: string, nodeId: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const target = snapshot.nodes.find((node) => node.id === nodeId);
		if (target) {
			for (const node of snapshot.nodes) {
				if (node.parent === nodeId) node.parent = target.parent;
			}
			target.deleted = true;
		}
		return changeOf(snapshot);
	});
}

export function reparentNode(sessionId: string, nodeId: string, newParent: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === nodeId);
		if (node) {
			node.parent = newParent;
			node.base_version = snapshot.version;
		}
		return changeOf(snapshot);
	});
}

export function writeContent(sessionId: string, nodeId: string, text: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === nodeId);
		if (node) {
			for (const entry of paths.get(pathKey(sessionId, snapshot.active_leaf ?? '')) ?? []) {
				if (entry.node_id === nodeId && entry.role === 'user') entry.message.content = text;
			}
			node.updated_at = Date.now();
			node.dirty = false;
		}
		return changeOf(snapshot);
	});
}

export function editBranch(sessionId: string, nodeId: string, text: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const target = snapshot.nodes.find((node) => node.id === nodeId);
		const index = nextNode++;
		const newId = `node-preview-${index}`;
		const now = Date.now();
		snapshot.nodes.push({
			id: newId,
			parent: target?.parent ?? 'root',
			ordinal: (target?.ordinal ?? 0) + 1,
			kind: 'turn',
			user_message_id: `tree-msg-preview-${index}`,
			label: text.slice(0, 40),
			deleted: false,
			dirty: false,
			base_version: snapshot.version,
			created_at: now,
			updated_at: now,
		});
		return { node_id: newId, version: snapshot.version };
	});
}

export function writeReply(sessionId: string, nodeId: string, text: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === nodeId);
		if (node?.reply) {
			node.reply.origin = 'human';
			node.reply.edited_at = Date.now();
			node.reply.state = 'kept';
		}
		const leaf = snapshot.active_leaf ?? '';
		for (const entry of paths.get(pathKey(sessionId, leaf)) ?? []) {
			if (entry.node_id === nodeId && entry.role === 'reply') entry.message.content = text;
		}
		return changeOf(snapshot);
	});
}

export function setReplyState(sessionId: string, nodeId: string, state: 'discarded' | 'kept') {
	return withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === nodeId);
		if (node?.reply) node.reply.state = state;
		if (state === 'discarded') {
			snapshot.dirty.entries = snapshot.dirty.entries.filter((entry) => entry.node_id !== nodeId);
		}
		return changeOf(snapshot);
	});
}

export function acknowledgeNode(sessionId: string, nodeId: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const node = snapshot.nodes.find((item) => item.id === nodeId);
		if (node) {
			node.dirty = false;
			if (node.reply) {
				node.reply.acknowledged = true;
				node.reply.model_drift = false;
			}
		}
		snapshot.dirty.entries = snapshot.dirty.entries.filter((entry) => entry.node_id !== nodeId);
		return changeOf(snapshot);
	});
}

export function undo(sessionId: string) {
	return withSnapshot(sessionId, (snapshot) => {
		snapshot.dirty.entries = [];
		for (const node of snapshot.nodes) node.dirty = false;
		return changeOf(snapshot);
	});
}

export function detach(sessionId: string, nodeId: string, label?: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const graftId = `graft-preview-${snapshot.pool.length + 1}`;
		const target = snapshot.nodes.find((node) => node.id === nodeId);
		const count = target ? 1 : 0;
		snapshot.pool.push({
			graft_id: graftId,
			...(label ? { label } : {}),
			node_count: count,
			detached_at: Date.now(),
		});
		if (target) target.deleted = true;
		return { graft_id: graftId, nodes: count, version: snapshot.version };
	});
}

export function attach(sessionId: string, graftId: string, parent: string) {
	return withSnapshot(sessionId, (snapshot) => {
		const before = snapshot.pool.length;
		snapshot.pool = snapshot.pool.filter((entry) => entry.graft_id !== graftId);
		if (snapshot.nodes.some((node) => node.id === parent)) snapshot.active_leaf = parent;
		return {
			moved: before === snapshot.pool.length ? 0 : 1,
			...(before === snapshot.pool.length ? { replaced_graft_id: graftId } : {}),
			version: snapshot.version,
		};
	});
}

export function startStep(sessionId: string, mode: string, nodeId?: string) {
	const snapshot = snapshots.get(sessionId);
	if (!snapshot) return undefined;
	const plan = nodeId ? [nodeId] : snapshot.dirty.entries.map((entry) => entry.node_id);
	const jobId = `step-preview-${Date.now()}`;
	pendingSteps.set(sessionId, { jobId, mode, plan });
	return { job_id: jobId, leaf: snapshot.active_leaf ?? undefined, plan };
}

export function pendingStepFor(sessionId: string): PreviewPendingStep | undefined {
	return pendingSteps.get(sessionId);
}

export function finishStep(sessionId: string): void {
	const pending = pendingSteps.get(sessionId);
	if (!pending) return;
	withSnapshot(sessionId, (snapshot) => {
		const dirty = new Set(pending.plan);
		snapshot.dirty.entries = snapshot.dirty.entries.filter((entry) => !dirty.has(entry.node_id));
		for (const node of snapshot.nodes) {
			if (dirty.has(node.id)) node.dirty = false;
		}
	});
	pendingSteps.delete(sessionId);
}

export function cancelStep(sessionId: string, jobId: string): boolean {
	const pending = pendingSteps.get(sessionId);
	if (!pending || pending.jobId !== jobId) return false;
	pendingSteps.delete(sessionId);
	return true;
}
