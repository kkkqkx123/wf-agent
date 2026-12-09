import { indexNodes, pathToRoot, type LayoutNode } from '#lib/chat/tree-layout';

/** Branch navigation queries over one tree snapshot.
 *
 * Preview (the node the next turn would grow under) and the active leaf (the
 * branch the session currently follows) are two different pointers; these
 * functions are the single place that decides how they relate.
 */

export interface BranchNodeLike extends LayoutNode {
	deleted: boolean;
	dirty?: boolean;
}

/** Nodes that can still be navigated: not deleted, not the virtual root. */
export function liveNodes<T extends BranchNodeLike>(nodes: readonly T[]): T[] {
	return nodes.filter((node) => !node.deleted && node.id !== 'root');
}

/** Children of one parent, excluding deleted nodes and the virtual root. */
export function childNodes<T extends BranchNodeLike>(
	nodes: readonly T[],
	parentId: string | null,
): T[] {
	return liveNodes(nodes).filter((node) => node.parent === (parentId ?? 'root'));
}

/** Siblings of one node: same parent, excluding itself. */
export function siblingsOf<T extends BranchNodeLike>(
	nodes: readonly T[],
	nodeId: string | null,
): T[] {
	if (!nodeId) return [];
	const byId = indexNodes(nodes);
	const target = byId.get(nodeId);
	if (!target) return [];
	return childNodes(nodes, target.parent).filter((node) => node.id !== nodeId);
}

/** Sibling count including the node itself, floored at one for display. */
export function siblingCount(nodes: readonly BranchNodeLike[], nodeId: string | null): number {
	if (!nodeId) return 1;
	const byId = indexNodes(nodes);
	if (!byId.has(nodeId)) return 1;
	return Math.max(1, siblingsOf(nodes, nodeId).length + 1);
}

/** Leaves of the live tree, ordered by the snapshot's own node order. */
export function leafNodes<T extends BranchNodeLike>(nodes: readonly T[]): T[] {
	const live = liveNodes(nodes);
	const parents = new Set(live.map((node) => node.parent));
	return live.filter((node) => !parents.has(node.id));
}

export interface PreviewState {
	/** True when the next turn would grow somewhere other than the active leaf. */
	diverged: boolean;
	/** True when the preview sits on the active path, so the turn forks a sibling. */
	onActivePath: boolean;
	previewId: string | null;
	activeLeaf: string | null;
}

/**
 * Relationship between the preview node and the active leaf. An absent
 * preview, or a preview that is already the active leaf, reads as aligned.
 */
export function previewState(
	nodes: readonly BranchNodeLike[],
	previewId: string | null,
	activeLeaf: string | null,
): PreviewState {
	if (!previewId || previewId === activeLeaf) {
		return { diverged: false, onActivePath: true, previewId, activeLeaf };
	}
	return {
		diverged: true,
		onActivePath: pathToRoot(nodes, activeLeaf).has(previewId),
		previewId,
		activeLeaf,
	};
}

/** Nodes flagged stale, in snapshot order. */
export function dirtyNodes<T extends BranchNodeLike>(nodes: readonly T[]): T[] {
	return liveNodes(nodes).filter((node) => node.dirty === true);
}

/** Whether a node can be removed: never the virtual root, never twice. */
export function canRemoveNode(node: BranchNodeLike): boolean {
	return node.id !== 'root' && !node.deleted;
}
