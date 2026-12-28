import { describe, expect, it, vi } from 'vitest';
import type { Execution, Metric } from '#lib/types/models';
import { ExecutionListController } from './execution-list.svelte';

function row(id: string): Execution {
	return { id } as unknown as Execution;
}

function pageOf(ids: string[], hasMore = false, nextCursor: string | null = null) {
	return {
		items: ids.map(row),
		hasMore,
		limit: 200,
		nextCursor,
	};
}

function controller(overrides?: {
	list?: (args: Record<string, unknown>) => Promise<ReturnType<typeof pageOf>>;
	onReloaded?: (ids: Set<string>) => void;
}) {
	const list = vi.fn(overrides?.list ?? (() => Promise.resolve(pageOf(['a', 'b'], true, 'c1'))));
	const stats = () => Promise.resolve([] as Metric[]);
	const watch = () => () => {};
	return {
		list,
		ctrl: new ExecutionListController({
			filters: () => ({}),
			list: list as never,
			stats,
			watch: watch as never,
			onReloaded: overrides?.onReloaded,
		}),
	};
}

describe('ExecutionListController', () => {
	it('reload populates the first page and reports ids', async () => {
		const seen: Set<string>[] = [];
		const { ctrl } = controller({ onReloaded: (ids) => seen.push(ids) });

		await ctrl.reload();

		expect(ctrl.items.map((item) => item.id)).toEqual(['a', 'b']);
		expect(ctrl.hasMore).toBe(true);
		expect(ctrl.loading).toBe(false);
		expect(seen).toEqual([new Set(['a', 'b'])]);
	});

	it('records a first-load failure without throwing', async () => {
		const { ctrl } = controller({ list: () => Promise.reject(new Error('boom')) });

		await ctrl.reload();

		expect(ctrl.error).toBe('boom');
		expect(ctrl.loading).toBe(false);
		expect(ctrl.items).toEqual([]);
	});

	it('loadMore appends and follows the cursor', async () => {
		const { ctrl, list } = controller({
			list: (args) =>
				Promise.resolve(
					args.cursor ? pageOf(['c'], false, null) : pageOf(['a', 'b'], true, 'c1'),
				),
		});

		await ctrl.reload();
		await ctrl.loadMore();

		expect(ctrl.items.map((item) => item.id)).toEqual(['a', 'b', 'c']);
		expect(ctrl.hasMore).toBe(false);
		expect(list).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: 'c1' }));
	});

	it('insertLatest prepends only unseen rows', async () => {
		const { ctrl, list } = controller({
			list: (args) =>
				Promise.resolve(
					args.cursor ? pageOf([], false, null) : pageOf(['a', 'b'], true, 'c1'),
				),
		});

		await ctrl.reload();
		list.mockImplementation(() => Promise.resolve(pageOf(['x', 'a'], false, null)));
		await ctrl.insertLatest();

		expect(ctrl.items.map((item) => item.id)).toEqual(['x', 'a', 'b']);
		expect([...ctrl.insertedIds]).toEqual(['x']);
	});

	it('marks updates when an insert fails', async () => {
		const { ctrl, list } = controller();

		await ctrl.reload();
		list.mockImplementation(() => Promise.reject(new Error('down')));
		await ctrl.insertLatest();

		expect(ctrl.hasUpdates).toBe(true);
	});
});
