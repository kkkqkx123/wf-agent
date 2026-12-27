import { describe, expect, it } from 'vitest';
import { CursorPagedList, OffsetPagedList } from './paged-list.svelte';

interface Row {
	id: string;
}

function rows(ids: string[]): Row[] {
	return ids.map((id) => ({ id }));
}

describe('CursorPagedList', () => {
	it('records a reload failure without throwing', async () => {
		const list = new CursorPagedList<Row>({
			pageSize: 10,
			key: (row) => row.id,
			fetch: () => Promise.reject(new Error('boom')),
		});

		await expect(list.reload()).resolves.toBeUndefined();
		expect(list.error).toBe('boom');
		expect(list.initialLoading).toBe(false);
	});

	it('records a loadMore failure without throwing and keeps loaded rows', async () => {
		const list = new CursorPagedList<Row>({
			pageSize: 10,
			key: (row) => row.id,
			fetch: (cursor) => {
				if (cursor === null) {
					return Promise.resolve({
						items: rows(['a']),
						hasMore: true,
						limit: 10,
						nextCursor: 'c1',
					});
				}
				return Promise.reject(new Error('down'));
			},
		});

		await list.reload();
		expect(list.items.map((row) => row.id)).toEqual(['a']);

		await expect(list.loadMore()).resolves.toBeUndefined();
		expect(list.error).toBe('down');
		expect(list.items.map((row) => row.id)).toEqual(['a']);
		expect(list.loadingMore).toBe(false);
	});
});

describe('OffsetPagedList', () => {
	it('records a loadMore failure without throwing', async () => {
		const list = new OffsetPagedList<Row>({
			pageSize: 10,
			key: (row) => row.id,
			fetch: (offset) => {
				if (offset === 0) {
					return Promise.resolve({ items: rows(['a']), hasMore: true, limit: 10, offset: 0 });
				}
				return Promise.reject(new Error('down'));
			},
		});

		await list.reload();
		await expect(list.loadMore()).resolves.toBeUndefined();
		expect(list.error).toBe('down');
		expect(list.items.map((row) => row.id)).toEqual(['a']);
	});

	it('clears the error on the next successful reload', async () => {
		let fail = true;
		const list = new OffsetPagedList<Row>({
			pageSize: 10,
			key: (row) => row.id,
			fetch: () => {
				if (fail) return Promise.reject(new Error('boom'));
				return Promise.resolve({ items: rows(['a']), hasMore: false, limit: 10, offset: 0 });
			},
		});

		await list.reload();
		expect(list.error).toBe('boom');

		fail = false;
		await list.reload();
		expect(list.error).toBeNull();
		expect(list.items.map((row) => row.id)).toEqual(['a']);
	});
});
