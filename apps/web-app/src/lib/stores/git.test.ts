import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { EventRecord } from '#lib/types/models';
import type { Fingerprint } from '#lib/services/git';

let currentFingerprint: Fingerprint = {
	statusHash: 'h1',
	head: 'head1',
	branchSummary: 'b1',
};

vi.mock('#lib/services/git', () => ({
	getFingerprint: vi.fn(async () => currentFingerprint),
}));

const liveHandlers = new Set<(event: EventRecord) => void>();

vi.mock('#lib/stores/live.svelte', () => ({
	live: {
		state: 'open' as const,
		subscribe: vi.fn((handler: (event: EventRecord) => void) => {
			liveHandlers.add(handler);
			return () => {
				liveHandlers.delete(handler);
			};
		}),
	},
}));

vi.mock('#lib/api/workspace', () => ({
	resolveDirectory: vi.fn(() => '/main'),
}));

import { git } from './git.svelte';

function emitGitChanged(metadata: Record<string, unknown>): void {
	const event: EventRecord = {
		id: 'evt-1',
		type: 'GIT_CHANGED',
		source: 'stream',
		at: '',
		executionId: null,
		payload: JSON.stringify(metadata),
	};
	for (const handler of [...liveHandlers]) handler(event);
}

async function flushMicrotasks(): Promise<void> {
	for (let i = 0; i < 10; i += 1) await Promise.resolve();
}

describe('GitStore directory subscriptions', () => {
	const unsubscribes: Array<() => void> = [];

	beforeEach(() => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		currentFingerprint = { statusHash: 'h1', head: 'head1', branchSummary: 'b1' };
	});

	afterEach(() => {
		for (const unsubscribe of unsubscribes.splice(0)) unsubscribe();
		liveHandlers.clear();
		vi.useRealTimers();
	});

	it('routes an event only to the directory it names', async () => {
		const a = vi.fn();
		const b = vi.fn();
		unsubscribes.push(git.subscribeDirectory('/a', a));
		unsubscribes.push(git.subscribeDirectory('/b/', b));
		await flushMicrotasks();

		emitGitChanged({ source: 'action', action: 'stage.toggle', directory: '/a', paths: ['x.rs'] });
		await flushMicrotasks();

		expect(a).toHaveBeenCalledTimes(1);
		expect(a).toHaveBeenCalledWith('/a', ['x.rs']);
		expect(b).not.toHaveBeenCalled();
	});

	it('falls back to the fingerprint for an unknown directory event', async () => {
		const listener = vi.fn();
		unsubscribes.push(git.subscribeDirectory('/a', listener));
		await flushMicrotasks();

		currentFingerprint = { statusHash: 'h2', head: 'head1', branchSummary: 'b1' };
		emitGitChanged({ source: 'action', action: 'commit', directory: '/elsewhere', paths: [] });
		await flushMicrotasks();

		expect(listener).toHaveBeenCalledTimes(1);
		expect(listener).toHaveBeenCalledWith('/a', []);
	});

	it('notifies on a fingerprint move without any event', async () => {
		const listener = vi.fn();
		unsubscribes.push(git.subscribeDirectory('/a', listener));
		await flushMicrotasks();
		expect(listener).not.toHaveBeenCalled();

		currentFingerprint = { statusHash: 'h2', head: 'head2', branchSummary: 'b1' };
		git.notifyExternalChange('/a');
		await flushMicrotasks();
		expect(listener).toHaveBeenCalledTimes(1);

		// An unchanged fingerprint never notifies twice.
		git.notifyExternalChange('/a');
		await flushMicrotasks();
		expect(listener).toHaveBeenCalledTimes(1);
	});

	it('main subscribers follow the resolved main directory', async () => {
		const listener = vi.fn();
		unsubscribes.push(git.subscribeLive(listener));
		await flushMicrotasks();

		emitGitChanged({ source: 'action', action: 'stage.toggle', directory: '/main', paths: ['m.rs'] });
		await flushMicrotasks();
		expect(listener).toHaveBeenCalledTimes(1);

		emitGitChanged({ source: 'action', action: 'stage.toggle', directory: '/other', paths: [] });
		await flushMicrotasks();
		// Unknown to the main bucket and fingerprint unchanged: no call.
		expect(listener).toHaveBeenCalledTimes(1);
	});
});
