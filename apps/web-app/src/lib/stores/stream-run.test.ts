import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	STREAM_FLUSH_MS,
	StreamRunStore,
	resolveRunPhase,
	streamFor,
	streamReleaseChunk,
	type RunPhaseInput,
} from './stream-run.svelte';

describe('streamReleaseChunk', () => {
	it('passes a small backlog through whole', () => {
		expect(streamReleaseChunk(0)).toBe(0);
		expect(streamReleaseChunk(120)).toBe(120);
		expect(streamReleaseChunk(320)).toBe(320);
	});

	it('releases a large backlog proportionally with a floor', () => {
		expect(streamReleaseChunk(1000)).toBe(500);
		expect(streamReleaseChunk(100000)).toBe(50000);
	});

	it('never releases more than the backlog', () => {
		for (const backlog of [321, 800, 5000, 99999]) {
			expect(streamReleaseChunk(backlog)).toBeLessThanOrEqual(backlog);
			expect(streamReleaseChunk(backlog)).toBeGreaterThan(0);
		}
	});
});

describe('StreamRunStore ownership', () => {
	it('matches only the session that started the run', () => {
		const store = new StreamRunStore();
		expect(store.belongsTo('s')).toBe(false);
		store.start('s');
		expect(store.belongsTo('s')).toBe(true);
		expect(store.belongsTo('other')).toBe(false);
	});
});

describe('StreamRunStore flushing', () => {
	it('drains the whole buffer when the run completes', () => {
		const store = new StreamRunStore();
		store.start('s');
		store.appendDelta('x'.repeat(1000));
		store.appendReasoning('r'.repeat(1000));
		store.complete();
		expect(store.answer).toHaveLength(1000);
		expect(store.reasoning).toHaveLength(1000);
		expect(store.done).toBe(true);
	});

	it('drains the whole buffer when the run fails', () => {
		const store = new StreamRunStore();
		store.start('s');
		store.appendDelta('y'.repeat(900));
		store.fail('boom');
		expect(store.answer).toHaveLength(900);
		expect(store.error).toBe('boom');
	});
});

function phaseInput(overrides: Partial<RunPhaseInput> = {}): RunPhaseInput {
	return {
		active: false,
		done: false,
		error: null,
		cancelled: false,
		answer: '',
		reasoning: '',
		tools: [],
		...overrides,
	};
}

describe('resolveRunPhase', () => {
	it('reports idle before a run starts', () => {
		expect(resolveRunPhase(phaseInput())).toBe('idle');
	});

	it('reports connecting for an active run with no output yet', () => {
		expect(resolveRunPhase(phaseInput({ active: true }))).toBe('connecting');
	});

	it('reports streaming once text or reasoning arrives', () => {
		expect(resolveRunPhase(phaseInput({ active: true, answer: 'hi' }))).toBe('streaming');
		expect(resolveRunPhase(phaseInput({ active: true, reasoning: 'thinking' }))).toBe('streaming');
	});

	it('reports tool-running while a tool is pending or running', () => {
		expect(resolveRunPhase(phaseInput({ active: true, tools: [{ status: 'running' }] }))).toBe(
			'tool-running',
		);
		expect(resolveRunPhase(phaseInput({ active: true, tools: [{ status: 'pending' }] }))).toBe(
			'tool-running',
		);
	});

	it('lets text take precedence over finished tools', () => {
		expect(
			resolveRunPhase(phaseInput({ active: true, answer: 'hi', tools: [{ status: 'completed' }] })),
		).toBe('streaming');
	});

	it('reports done only for a settled run', () => {
		expect(resolveRunPhase(phaseInput({ done: true }))).toBe('done');
	});

	it('reports terminal states even when still marked active', () => {
		expect(resolveRunPhase(phaseInput({ active: true, error: 'boom' }))).toBe('failed');
		expect(resolveRunPhase(phaseInput({ active: true, cancelled: true }))).toBe('cancelled');
	});

	it('prefers failure over cancellation when both are set', () => {
		expect(resolveRunPhase(phaseInput({ active: true, error: 'boom', cancelled: true }))).toBe(
			'failed',
		);
	});
});

describe('StreamRunStore phase', () => {
	afterEach(() => vi.useRealTimers());

	it('tracks the run through its lifecycle', () => {
		vi.useFakeTimers();
		const store = new StreamRunStore();
		expect(store.phase).toBe('idle');
		store.start('s');
		expect(store.phase).toBe('connecting');
		store.appendDelta('hi');
		vi.advanceTimersByTime(STREAM_FLUSH_MS);
		expect(store.phase).toBe('streaming');
		store.complete();
		expect(store.phase).toBe('done');
	});
});

describe('streamFor isolation', () => {
	it('returns one stable instance per session key', () => {
		expect(streamFor('iso-a')).toBe(streamFor('iso-a'));
		expect(streamFor('iso-a')).not.toBe(streamFor('iso-b'));
	});

	it('keeps cross-session runs from preempting each other', () => {
		const first = streamFor('iso-c');
		const second = streamFor('iso-d');
		first.start('iso-c');
		second.start('iso-d');
		expect(first.active).toBe(true);
		expect(second.active).toBe(true);
		expect(first.belongsTo('iso-c')).toBe(true);
		expect(second.belongsTo('iso-d')).toBe(true);
		first.stop();
		second.stop();
	});
});
