import { describe, expect, it } from 'vitest';
import { columnLayout, depthMap, pathToRoot } from './tree-layout';

interface Node {
	id: string;
	parent: string;
	ordinal?: number;
	created_at?: number;
}

function node(id: string, parent: string, ordinal = 0): Node {
	return { id, parent, ordinal, created_at: 0 };
}

describe('depthMap', () => {
	it('counts edges from the virtual root', () => {
		const nodes = [node('a', 'root'), node('b', 'a'), node('c', 'b')];
		expect([...depthMap(nodes).entries()]).toEqual([
			['a', 0],
			['b', 1],
			['c', 2],
		]);
	});

	it('stops at a missing parent and at a cycle', () => {
		const nodes = [node('orphan', 'ghost'), node('x', 'y'), node('y', 'x')];
		const depth = depthMap(nodes);
		expect(depth.get('orphan')).toBe(0);
		expect(depth.get('x')).toBe(1);
		expect(depth.get('y')).toBe(1);
	});
});

describe('pathToRoot', () => {
	it('walks up to the root without including it', () => {
		const nodes = [node('a', 'root'), node('b', 'a'), node('c', 'b')];
		expect([...pathToRoot(nodes, 'c')]).toEqual(['c', 'b', 'a']);
	});

	it('returns an empty set for an absent node', () => {
		expect(pathToRoot([node('a', 'root')], null).size).toBe(0);
		expect(pathToRoot([node('a', 'root')], 'ghost').size).toBe(0);
	});

	it('cuts a cycle instead of looping', () => {
		const nodes = [node('x', 'y'), node('y', 'x')];
		expect(pathToRoot(nodes, 'x').size).toBe(2);
	});
});

describe('columnLayout', () => {
	it('places one column per depth and orders rows by ordinal', () => {
		const nodes = [node('a', 'root', 0), node('b', 'a', 1), node('c', 'a', 0), node('d', 'b', 0)];
		const layout = columnLayout(nodes, { columnWidth: 100, rowHeight: 50 });
		expect(layout.columns).toBe(3);
		expect(layout.rows).toBe(2);
		expect(layout.byId.get('a')).toMatchObject({ x: 0, y: 0 });
		expect(layout.byId.get('c')).toMatchObject({ x: 100, y: 0 });
		expect(layout.byId.get('b')).toMatchObject({ x: 100, y: 50 });
		expect(layout.byId.get('d')).toMatchObject({ x: 200, y: 0 });
	});

	it('keeps an orphan visible in the first column', () => {
		const layout = columnLayout([node('orphan', 'ghost')], { columnWidth: 100 });
		expect(layout.byId.get('orphan')).toMatchObject({ x: 0, y: 0 });
	});

	it('never shrinks below the minimum canvas size', () => {
		const layout = columnLayout([node('a', 'root')], { minWidth: 400, minHeight: 200 });
		expect(layout.width).toBeGreaterThanOrEqual(400);
		expect(layout.height).toBeGreaterThanOrEqual(200);
	});

	it('handles an empty snapshot', () => {
		const layout = columnLayout([]);
		expect(layout.placed).toEqual([]);
		expect(layout.columns).toBe(0);
	});
});
