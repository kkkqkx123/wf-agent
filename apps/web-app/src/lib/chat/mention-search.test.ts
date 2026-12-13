import { describe, expect, it } from 'vitest';
import type { MentionCandidate } from '#lib/services/mentions';
import { groupCandidates, modeMatches } from './mention-search.svelte';

function hit(kind: string, id: string, data?: Record<string, unknown>): MentionCandidate {
	return { kind, id, label: id, ...(data ? { data } : {}) } as MentionCandidate;
}

describe('modeMatches', () => {
	const file = hit('file', 'src/app.ts');
	const dir = hit('file', 'src', { kind: 'directory' });
	const agent = hit('agent', 'planner');

	it('keeps everything in the all mode', () => {
		expect([file, dir, agent].every((item) => modeMatches(item, 'all'))).toBe(true);
	});

	it('separates files from directories', () => {
		expect(modeMatches(file, 'files')).toBe(true);
		expect(modeMatches(dir, 'files')).toBe(false);
		expect(modeMatches(dir, 'directories')).toBe(true);
		expect(modeMatches(file, 'directories')).toBe(false);
	});

	it('treats entities as resources and files as both', () => {
		expect(modeMatches(agent, 'resources')).toBe(true);
		expect(modeMatches(file, 'resources')).toBe(false);
		expect(modeMatches(file, 'files-and-dirs')).toBe(true);
		expect(modeMatches(agent, 'files-and-dirs')).toBe(false);
	});
});

describe('groupCandidates', () => {
	it('keeps search order inside a group and orders groups by priority', () => {
		const groups = groupCandidates([
			hit('tool', 'shell'),
			hit('file', 'a.ts'),
			hit('file', 'b.ts'),
			hit('skill', 'review'),
		]);
		expect(groups.map((group) => group.type)).toEqual(['file', 'skill', 'tool']);
		expect(groups[0].items.map((item) => item.id)).toEqual(['a.ts', 'b.ts']);
	});

	it('collapses server aliases into their display kind', () => {
		const groups = groupCandidates([hit('wf', 'w1'), hit('agent_loop', 'a1')]);
		expect(groups.map((group) => group.type)).toEqual(['workflow', 'agent']);
	});

	it('returns nothing for an empty list', () => {
		expect(groupCandidates([])).toEqual([]);
	});
});
