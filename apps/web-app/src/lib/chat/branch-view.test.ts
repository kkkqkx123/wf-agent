import { describe, expect, it } from 'vitest';
import {
	linearBranchView,
	resolveBranchView,
	treeBranchView,
} from './branch-view';
import type { LoopMessage } from '#lib/types/models';

function message(id: string): LoopMessage {
	return {
		id,
		role: 'user',
		content: id,
		createdAt: new Date(0).toISOString(),
		tokens: null,
		toolName: null,
		thinking: null,
		images: [],
	};
}

describe('linearBranchView', () => {
	it('maps the message list directly with linear position', () => {
		const messages = [message('a'), message('b')];
		const view = linearBranchView(messages);
		expect(view.messages).toBe(messages);
		expect(view.branch).toMatchObject({ kind: 'linear', leafId: null, depth: 2, siblingCount: 1 });
	});
});

describe('treeBranchView', () => {
	it('carries the leaf position of the projected path', () => {
		const messages = [message('a')];
		const view = treeBranchView(messages, 'n-3', 4, 2);
		expect(view.messages).toBe(messages);
		expect(view.branch).toMatchObject({
			kind: 'tree',
			leafId: 'n-3',
			depth: 4,
			siblingCount: 2,
		});
	});

	it('floors the sibling count at one', () => {
		const view = treeBranchView([], null, 0, 0);
		expect(view.branch.siblingCount).toBe(1);
	});
});

describe('resolveBranchView', () => {
	it('resolves the linear read path without tree info', () => {
		const messages = [message('a')];
		const view = resolveBranchView('linear', messages);
		expect(view.branch.kind).toBe('linear');
		expect(view.messages).toBe(messages);
	});

	it('falls back to path length when the tree position is absent', () => {
		const messages = [message('a'), message('b')];
		const view = resolveBranchView('tree', messages);
		expect(view.branch).toMatchObject({ kind: 'tree', leafId: null, depth: 2 });
	});
});
