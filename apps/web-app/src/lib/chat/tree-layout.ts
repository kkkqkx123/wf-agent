/** Geometry of the conversation tree: depth, ancestry and column layout.
 *
 * The canvas renders whatever these functions return; nothing here touches
 * Svelte state, so the geometry is testable without a component.
 */

/** Minimal node shape the geometry needs. */
export interface LayoutNode {
	id: string;
	parent: string;
	ordinal?: number;
	created_at?: number;
}

/** Virtual parent of every root-level node. */
const TREE_ROOT = 'root';

/** Horizontal distance between two depth columns. */
export const COLUMN_WIDTH = 190;
/** Vertical distance between two rows of the same column. */
export const ROW_HEIGHT = 76;

export interface ColumnLayoutOptions {
	columnWidth?: number;
	rowHeight?: number;
	nodeWidth?: number;
	nodeHeight?: number;
	minWidth?: number;
	minHeight?: number;
}

/** One node with its top-left corner in layout space. */
export interface PlacedNode<T> {
	node: T;
	x: number;
	y: number;
}

export interface TreeLayout<T> {
	placed: PlacedNode<T>[];
	byId: Map<string, PlacedNode<T>>;
	columns: number;
	rows: number;
	width: number;
	height: number;
}

/** Index nodes by id, keeping the first occurrence of a duplicate id. */
export function indexNodes<T extends { id: string }>(nodes: readonly T[]): Map<string, T> {
	const byId = new Map<string, T>();
	for (const node of nodes) {
		if (!byId.has(node.id)) byId.set(node.id, node);
	}
	return byId;
}

/**
 * Depth of every node, counting edges to the virtual root. A missing parent
 * ends the walk, and a cyclic parent chain is cut at the first repeat, so a
 * corrupt snapshot degrades to a shallower depth instead of hanging.
 */
export function depthMap<T extends LayoutNode>(nodes: readonly T[]): Map<string, number> {
	const byId = indexNodes(nodes);
	const depth = new Map<string, number>();
	for (const node of nodes) {
		let steps = 0;
		let parent = node.parent;
		const seen = new Set<string>([node.id]);
		while (parent && parent !== TREE_ROOT && byId.has(parent) && !seen.has(parent)) {
			seen.add(parent);
			parent = byId.get(parent)?.parent ?? '';
			steps += 1;
		}
		depth.set(node.id, steps);
	}
	return depth;
}

/** Node ids from one node up to the root, cycle-safe. */
export function pathToRoot<T extends LayoutNode>(
	nodes: readonly T[],
	nodeId: string | null | undefined,
): Set<string> {
	const byId = indexNodes(nodes);
	const path = new Set<string>();
	let current = nodeId ?? '';
	while (current && current !== TREE_ROOT && byId.has(current) && !path.has(current)) {
		path.add(current);
		current = byId.get(current)?.parent ?? '';
	}
	return path;
}

/**
 * Column layout: one column per depth, rows ordered by ordinal then creation
 * time. Nodes whose parent is missing still get a column, so an orphaned
 * subtree stays visible instead of disappearing.
 */
export function columnLayout<T extends LayoutNode>(
	nodes: readonly T[],
	options: ColumnLayoutOptions = {},
): TreeLayout<T> {
	const columnWidth = options.columnWidth ?? COLUMN_WIDTH;
	const rowHeight = options.rowHeight ?? ROW_HEIGHT;
	const nodeWidth = options.nodeWidth ?? COLUMN_WIDTH - 40;
	const nodeHeight = options.nodeHeight ?? 52;
	const minWidth = options.minWidth ?? 320;
	const minHeight = options.minHeight ?? 180;

	const depth = depthMap(nodes);
	const columns = new Map<number, T[]>();
	for (const node of nodes) {
		const column = depth.get(node.id) ?? 0;
		const bucket = columns.get(column);
		if (bucket) bucket.push(node);
		else columns.set(column, [node]);
	}

	const placed: PlacedNode<T>[] = [];
	let rows = 1;
	let deepest = 0;
	for (const [column, bucket] of [...columns.entries()].sort((a, b) => a[0] - b[0])) {
		rows = Math.max(rows, bucket.length);
		deepest = Math.max(deepest, column);
		const ordered = [...bucket].sort(
			(a, b) => (a.ordinal ?? 0) - (b.ordinal ?? 0) || (a.created_at ?? 0) - (b.created_at ?? 0),
		);
		ordered.forEach((node, index) => {
			placed.push({ node, x: column * columnWidth, y: index * rowHeight });
		});
	}

	const byId = new Map(placed.map((entry) => [entry.node.id, entry]));
	return {
		placed,
		byId,
		columns: columns.size,
		rows,
		width: Math.max(minWidth, deepest * columnWidth + nodeWidth),
		height: Math.max(minHeight, rows * rowHeight + nodeHeight),
	};
}
