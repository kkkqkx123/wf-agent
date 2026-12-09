import { describe, expect, it } from 'vitest';
import {
	canRemoveNode,
	childNodes,
	dirtyNodes,
	leafNodes,
	previewState,
	siblingCount,
	siblingsOf,
} from './branch-nav';

interface Node {
	id: string;
	parent: string;
	deleted: boolean;
	dirty?: boolean;
}

function node(id: string, parent: string, extra: Partial<Node> = {}): Node {
	return { id, parent, deleted: false, ...extra };
}

const tree: Node[] = [
	node('a', 'root'),
	node('b', 'a'),
	node('c', 'a'),
	node('d', 'b'),
	node('gone', 'a', { deleted: true }),
];

describe('siblingsOf', () => {
	it('lists the other children of the same parent', () => {
		expect(siblingsOf(tree, 'b').map((entry) => entry.id)).toEqual(['c']);
	});

	it('excludes deleted siblings', () => {
		expect(siblingsOf(tree, 'c').map((entry) => entry.id)).toEqual(['b']);
	});

	it('returns nothing for an unknown or absent node', () => {
		expect(siblingsOf(tree, null)).toEqual([]);
		expect(siblingsOf(tree, 'ghost')).toEqual([]);
	});
});

describe('siblingCount', () => {
	it('counts the node together with its siblings', () => {
		expect(siblingCount(tree, 'b')).toBe(2);
		expect(siblingCount(tree, 'a')).toBe(1);
	});

	it('floors at one for an unresolved node', () => {
		expect(siblingCount(tree, null)).toBe(1);
		expect(siblingCount(tree, 'ghost')).toBe(1);
	});
});

describe('childNodes', () => {
	it('lists the live children of the virtual root', () => {
		expect(childNodes(tree, null).map((entry) => entry.id)).toEqual(['a']);
	});
});

describe('leafNodes', () => {
	it('returns nodes nothing points at, excluding the root and deletions', () => {
		expect(leafNodes(tree).map((entry) => entry.id)).toEqual(['c', 'd']);
	});
});

describe('previewState', () => {
	it('reads as aligned without a preview or on the active leaf', () => {
		expect(previewState(tree, null, 'd').diverged).toBe(false);
		expect(previewState(tree, 'd', 'd').diverged).toBe(false);
	});

	it('reports a preview on the active path as diverged but reachable', () => {
		const state = previewState(tree, 'b', 'd');
		expect(state.diverged).toBe(true);
		expect(state.onActivePath).toBe(true);
	});

	it('reports a preview on another branch as diverged and off-path', () => {
		const state = previewState(tree, 'c', 'd');
		expect(state.diverged).toBe(true);
		expect(state.onActivePath).toBe(false);
	});
});

describe('dirtyNodes', () => {
	it('keeps only live stale nodes', () => {
		const nodes = [
			node('a', 'root', { dirty: true }),
			node('b', 'a'),
			node('c', 'a', { dirty: true }),
		];
		expect(dirtyNodes(nodes).map((entry) => entry.id)).toEqual(['a', 'c']);
	});
});

describe('canRemoveNode', () => {
	it('refuses the virtual root and deleted nodes', () => {
		expect(canRemoveNode(node('root', ''))).toBe(false);
		expect(canRemoveNode(node('a', 'root', { deleted: true }))).toBe(false);
		expect(canRemoveNode(node('a', 'root'))).toBe(true);
	});
});
