import { describe, expect, it } from 'vitest';
import { SectionLoader } from './section-loader.svelte';

describe('SectionLoader', () => {
	it('runs the task once per key and skips seen sections', async () => {
		const loader = new SectionLoader();
		let calls = 0;

		const first = await loader.loadOnce('a', async () => {
			calls += 1;
		});
		const second = await loader.loadOnce('a', async () => {
			calls += 1;
		});

		expect(first).toEqual({ ok: true, skipped: false });
		expect(second).toEqual({ ok: true, skipped: true });
		expect(calls).toBe(1);
		expect(loader.seen('a')).toBe(true);
	});

	it('exposes the first-load lifecycle on the loading flag', async () => {
		const loader = new SectionLoader();
		const states: Array<[boolean, string | null]> = [];

		await loader.loadOnce('a', async () => {
			states.push([loader.loading, loader.error]);
		});

		expect(states).toEqual([[true, null]]);
		expect(loader.loading).toBe(false);
		expect(loader.error).toBeNull();
	});

	it('uses the refreshing flag for background loads and keeps inline error clear', async () => {
		const loader = new SectionLoader();
		const states: boolean[] = [];

		await loader.loadOnce(
			'a',
			async () => {
				states.push(loader.refreshing);
			},
			{ background: true },
		);

		expect(states).toEqual([true]);
		expect(loader.refreshing).toBe(false);
		expect(loader.error).toBeNull();
	});

	it('rolls back the seen marker on failure so the next attempt retries', async () => {
		const loader = new SectionLoader();
		let calls = 0;

		const failed = await loader.loadOnce('a', async () => {
			calls += 1;
			throw new Error('boom');
		});

		expect(failed).toEqual({ ok: false, skipped: false, error: 'boom' });
		expect(loader.seen('a')).toBe(false);
		expect(loader.error).toBe('boom');

		await loader.loadOnce('a', async () => {
			calls += 1;
		});
		expect(calls).toBe(2);
		expect(loader.seen('a')).toBe(true);
	});

	it('returns the failure without touching inline error for background loads', async () => {
		const loader = new SectionLoader();

		const failed = await loader.loadOnce(
			'a',
			async () => {
				throw new Error('down');
			},
			{ background: true },
		);

		expect(failed).toEqual({ ok: false, skipped: false, error: 'down' });
		expect(loader.error).toBeNull();
	});

	it('invalidate forces a reload of listed sections only', async () => {
		const loader = new SectionLoader();
		let aCalls = 0;
		let bCalls = 0;

		await loader.loadOnce('a', async () => {
			aCalls += 1;
		});
		await loader.loadOnce('b', async () => {
			bCalls += 1;
		});

		loader.invalidate('a');
		expect(loader.seen('a')).toBe(false);
		expect(loader.seen('b')).toBe(true);

		await loader.loadOnce('a', async () => {
			aCalls += 1;
		});
		expect(aCalls).toBe(2);
		expect(bCalls).toBe(1);
	});

	it('invalidate with no keys clears every section', async () => {
		const loader = new SectionLoader();

		await loader.loadOnce('a', async () => {});
		loader.invalidate();

		expect(loader.seen('a')).toBe(false);
	});

	it('markSeen records a section without running a task', async () => {
		const loader = new SectionLoader();

		loader.markSeen('query');
		const result = await loader.loadOnce('query', async () => {
			throw new Error('must not run');
		});

		expect(result.skipped).toBe(true);
	});
});
