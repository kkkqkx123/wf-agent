/**
 * Preview coverage for every conversation-tree service call.
 *
 * `coverage.test.ts` can only see literal `client.GET/POST` paths. The tree
 * service builds its URLs through helpers and `openGetStream`, so this domain
 * test is the executable guard that every endpoint has a mock route and the
 * response shape matches the service contract.
 */

import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('#lib/api/client', async () => await import('../client.preview'));

import { TREE_PREVIEW_FAIL_PREFIX, TREE_PREVIEW_SESSION_ID } from '#lib/fixtures/conversationTree';
import { createChatAnchor, deleteChatAnchor, fetchChatAnchors } from '#lib/services/chat-sessions';
import { pendingTurnFor, resetConversationTreePreview } from './conversation-tree-state';
import {
	acknowledgeTreeNode,
	attachTreeGraft,
	cancelTreeStep,
	cancelTreeTurn,
	createTreeSession,
	deleteTreeNode,
	deleteTreeSession,
	detachTreeSubtree,
	discardTreeNodeReply,
	editTreeNodeBranch,
	fetchTreeDirty,
	fetchTreePath,
	fetchTreeSnapshot,
	insertTreeNodeBefore,
	listTreeGrafts,
	reparentTreeNode,
	restoreTreeNodeReply,
	setTreeLeaf,
	spliceTreeNode,
	stepTreeSession,
	submitTreeTurn,
	undoTreeSurgery,
	writeTreeNodeContent,
	writeTreeNodeReply,
} from '#lib/services/conversation-tree';

describe('preview conversation tree routes', () => {
	beforeEach(() => {
		resetConversationTreePreview();
	});

	it('serves the seeded snapshot, path and dirty list', async () => {
		const snapshot = await fetchTreeSnapshot(TREE_PREVIEW_SESSION_ID);
		expect(snapshot.nodes.length).toBeGreaterThan(0);
		expect(snapshot.active_leaf).toBe('node-3');
		expect(snapshot.pool.length).toBeGreaterThan(0);

		const path = await fetchTreePath(TREE_PREVIEW_SESSION_ID, 'node-3');
		expect(path.some((entry) => entry.role === 'user')).toBe(true);
		expect(path.some((entry) => entry.role === 'reply')).toBe(true);

		const dirty = await fetchTreeDirty(TREE_PREVIEW_SESSION_ID, 'node-3');
		expect(dirty.entries.length).toBeGreaterThan(0);
	});

	it('serves a distinct path for the previewed sibling branch', async () => {
		const active = await fetchTreePath(TREE_PREVIEW_SESSION_ID, 'node-3');
		const preview = await fetchTreePath(TREE_PREVIEW_SESSION_ID, 'node-2b');
		expect(preview.map((entry) => entry.message.id)).not.toEqual(
			active.map((entry) => entry.message.id),
		);
		expect(preview.at(-1)?.node_id).toBe('node-2b');
		expect(active.at(-1)?.node_id).toBe('node-3');
	});

	it('rejects a fixture-injected failing turn', async () => {
		await expect(
			submitTreeTurn(TREE_PREVIEW_SESSION_ID, {
				profileId: 'claude-sonnet',
				message: `${TREE_PREVIEW_FAIL_PREFIX} this send`,
			}),
		).rejects.toThrow();
		// The rejection must not leave a pending turn behind to stream later.
		expect(pendingTurnFor(TREE_PREVIEW_SESSION_ID)).toBeUndefined();
	});

	it('seeds anchors for both position kinds', async () => {
		const anchors = await fetchChatAnchors(TREE_PREVIEW_SESSION_ID);
		expect(anchors.length).toBe(2);
		expect(anchors.some((anchor) => anchor.position.kind === 'messageRange')).toBe(true);
		expect(anchors.some((anchor) => anchor.position.kind === 'treeNode')).toBe(true);

		const created = await createChatAnchor(TREE_PREVIEW_SESSION_ID, {
			endMessageId: 'tree-msg-02',
			summary: 'Preview anchor',
		});
		expect(created.id).toBeTruthy();
		expect(await deleteChatAnchor(TREE_PREVIEW_SESSION_ID, created.id)).toBe(true);
	});

	it('creates a session, submits a turn and cancels it', async () => {
		const created = await createTreeSession({ profileId: 'claude-sonnet' });
		expect(created.session_id).toBeTruthy();

		const empty = await fetchTreeSnapshot(created.session_id);
		expect(empty.nodes).toEqual([]);

		const handle = await submitTreeTurn(created.session_id, {
			profileId: 'claude-sonnet',
			message: 'Preview a new branch',
		});
		expect(handle.node_id).toBeTruthy();

		const inflight = await fetchTreeSnapshot(created.session_id);
		expect(inflight.inflight?.turn_id).toBe(handle.turn_id);

		expect(await cancelTreeTurn(created.session_id, handle.turn_id)).toBe(true);
		const interrupted = await fetchTreeSnapshot(created.session_id);
		expect(interrupted.inflight).toBeUndefined();
	});

	it('steps and cancels a step job', async () => {
		const step = await stepTreeSession(TREE_PREVIEW_SESSION_ID, {
			mode: 'single',
			nodeId: 'node-3',
		});
		expect(step.plan).toEqual(['node-3']);
		expect(await cancelTreeStep(TREE_PREVIEW_SESSION_ID, step.job_id)).toBe(true);
	});

	it('runs every surgery entry point', async () => {
		const leafVersion = await setTreeLeaf(TREE_PREVIEW_SESSION_ID, 'node-2b');
		expect(leafVersion).toBeGreaterThan(0);

		const inserted = await insertTreeNodeBefore(TREE_PREVIEW_SESSION_ID, 'node-2', {
			text: 'A new premise',
			premise: true,
		});
		expect(inserted.node_id).toBeTruthy();

		const edited = await editTreeNodeBranch(TREE_PREVIEW_SESSION_ID, 'node-2', {
			text: 'Branch from here',
		});
		expect(edited.node_id).toBeTruthy();

		expect(
			(await writeTreeNodeContent(TREE_PREVIEW_SESSION_ID, 'node-2', { text: 'Rewritten' })).dirty,
		).toBeGreaterThanOrEqual(0);
		expect(
			(await writeTreeNodeReply(TREE_PREVIEW_SESSION_ID, 'node-1', { text: 'Human reply' })).dirty,
		).toBeGreaterThanOrEqual(0);
		expect(
			(await discardTreeNodeReply(TREE_PREVIEW_SESSION_ID, 'node-1')).dirty,
		).toBeGreaterThanOrEqual(0);
		expect(
			(await restoreTreeNodeReply(TREE_PREVIEW_SESSION_ID, 'node-1')).dirty,
		).toBeGreaterThanOrEqual(0);
		expect(
			(await acknowledgeTreeNode(TREE_PREVIEW_SESSION_ID, 'node-3')).dirty,
		).toBeGreaterThanOrEqual(0);
		expect(
			(await reparentTreeNode(TREE_PREVIEW_SESSION_ID, 'node-3', { newParent: 'node-2b' })).dirty,
		).toBeGreaterThanOrEqual(0);
		expect((await spliceTreeNode(TREE_PREVIEW_SESSION_ID, 'premise-1')).version).toBeGreaterThan(0);

		const detached = await detachTreeSubtree(TREE_PREVIEW_SESSION_ID, {
			nodeId: 'node-2b',
			label: 'Preview graft',
		});
		expect(detached.graft_id).toBeTruthy();
		const grafts = await listTreeGrafts(TREE_PREVIEW_SESSION_ID);
		expect(grafts.some((graft) => graft.graft_id === detached.graft_id)).toBe(true);
		const attached = await attachTreeGraft(TREE_PREVIEW_SESSION_ID, {
			graftId: detached.graft_id,
			parent: 'node-1',
		});
		expect(attached.moved).toBeGreaterThanOrEqual(0);

		expect((await deleteTreeNode(TREE_PREVIEW_SESSION_ID, 'node-3')).version).toBeGreaterThan(0);
		expect((await undoTreeSurgery(TREE_PREVIEW_SESSION_ID)).version).toBeGreaterThan(0);
	});

	it('deletes a session', async () => {
		const created = await createTreeSession({ profileId: 'claude-sonnet' });
		expect(await deleteTreeSession(created.session_id)).toBe(true);
		await expect(fetchTreeSnapshot(created.session_id)).rejects.toThrow();
	});
});
