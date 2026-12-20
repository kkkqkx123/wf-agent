import { beforeEach, describe, expect, it, vi } from 'vitest';
import { listStarters } from '#lib/services/starters';
import { StarterStore } from './starter-store.svelte';

// Only the network call is replaced; the locale normalizer and the
// suggestion mapper run for real so the shared rules stay under test.
vi.mock('#lib/services/starters', async (importActual) => {
	const actual = await importActual<typeof import('#lib/services/starters')>();
	return { ...actual, listStarters: vi.fn() };
});

function row(id: string, enabled: boolean, locale = 'en') {
	return {
		id,
		title: `title ${id}`,
		content: `content ${id}`,
		locale,
		tags: [],
		enabled,
		isDefault: false,
		isSystem: false,
		usageCount: 0,
		updatedAt: '',
	};
}

describe('StarterStore', () => {
	let store: StarterStore;

	beforeEach(() => {
		store = new StarterStore();
		vi.mocked(listStarters).mockReset();
	});

	it('keeps enabled rows and drops disabled ones from the probe', async () => {
		vi.mocked(listStarters).mockResolvedValue([row('a', true, 'zh'), row('b', false, 'zh')]);

		await store.load('zh-CN');

		// Region suffixes fold to the base language for the request.
		expect(listStarters).toHaveBeenCalledWith({ locale: 'zh', includeDisabled: true });
		expect(store.suggestions).toEqual([{ id: 'a', title: 'title a', content: 'content a' }]);
		expect(store.backendOk).toBe(true);
	});

	it('treats an all-disabled backend list as an intentional hide', async () => {
		vi.mocked(listStarters).mockResolvedValue([row('a', false, 'en'), row('b', false, 'en')]);

		await store.load('en');

		// A reachable backend with zero enabled rows stays empty; the
		// built-in suggestions must not sneak back in.
		expect(store.suggestions).toEqual([]);
		expect(store.backendOk).toBe(true);
	});

	it('retries in English only when the locale has no rows at all', async () => {
		vi.mocked(listStarters).mockImplementation(async (params) =>
			params?.locale === 'en' ? [row('en1', true)] : [],
		);

		await store.load('zh');

		expect(listStarters).toHaveBeenCalledTimes(2);
		expect(listStarters).toHaveBeenLastCalledWith({ locale: 'en', includeDisabled: true });
		expect(store.suggestions).toEqual([{ id: 'en1', title: 'title en1', content: 'content en1' }]);
		expect(store.backendOk).toBe(true);
	});

	it('keeps an empty list when English has no rows either', async () => {
		vi.mocked(listStarters).mockResolvedValue([]);

		await store.load('zh');

		expect(listStarters).toHaveBeenCalledTimes(2);
		expect(store.suggestions).toEqual([]);
		expect(store.backendOk).toBe(true);
	});

	it('marks an unreachable backend so callers keep the built-in fallback', async () => {
		vi.mocked(listStarters).mockRejectedValue(new Error('network down'));

		await store.load('en');

		expect(store.suggestions).toEqual([]);
		expect(store.backendOk).toBe(false);
	});

	it('marks the English retry failure the same way', async () => {
		vi.mocked(listStarters).mockImplementation(async (params) => {
			if (params?.locale === 'en') throw new Error('network down');
			return [];
		});

		await store.load('zh');

		expect(store.suggestions).toEqual([]);
		expect(store.backendOk).toBe(false);
	});

	it('serves a repeated load of the same locale from the shared state', async () => {
		vi.mocked(listStarters).mockResolvedValue([row('a', true)]);

		await store.load('en');
		await store.load('en');

		expect(listStarters).toHaveBeenCalledTimes(1);
		expect(store.suggestions).toHaveLength(1);
	});

	it('joins concurrent loads of the same locale into one request', async () => {
		vi.mocked(listStarters).mockResolvedValue([row('a', true)]);

		await Promise.all([store.load('en'), store.load('en')]);

		expect(listStarters).toHaveBeenCalledTimes(1);
	});

	it('reloads when the locale changes', async () => {
		vi.mocked(listStarters).mockImplementation(async (params) => [
			row(`row-${params?.locale ?? 'en'}`, true),
		]);

		await store.load('en');
		await store.load('zh');

		expect(listStarters).toHaveBeenCalledTimes(2);
		expect(store.suggestions).toEqual([
			{ id: 'row-zh', title: 'title row-zh', content: 'content row-zh' },
		]);
	});
});
