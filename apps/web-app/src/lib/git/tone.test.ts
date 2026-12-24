import { describe, expect, it } from 'vitest';
import { branchRowClass, commitRowClass, fileRowClass, markerClass } from './tone';

describe('fileRowClass', () => {
	it('marks conflicted rows destructive and bold', () => {
		expect(fileRowClass({ staged: 'U', unstaged: 'U', renamedFrom: null })).toBe(
			'text-destructive font-semibold',
		);
	});

	it('marks staged additions green and unstaged modifications amber', () => {
		expect(fileRowClass({ staged: 'A', unstaged: '.', renamedFrom: null })).toBe('text-success');
		expect(fileRowClass({ staged: '.', unstaged: 'M', renamedFrom: null })).toBe('text-warning');
	});

	it('marks untracked rows muted', () => {
		expect(fileRowClass({ staged: '?', unstaged: '?', renamedFrom: null })).toBe(
			'text-muted-foreground',
		);
	});
});

describe('markerClass', () => {
	it('dims clean markers and colors staged additions green', () => {
		expect(markerClass('.', 'staged')).toBe('text-muted-foreground/50');
		expect(markerClass('A', 'staged')).toBe('text-success');
		expect(markerClass('M', 'unstaged')).toBe('text-warning');
	});
});

describe('branchRowClass', () => {
	it('highlights the current branch', () => {
		expect(branchRowClass({ current: true })).toBe('text-warning font-semibold');
		expect(branchRowClass({ current: false })).toBe('text-foreground');
	});
});

describe('commitRowClass', () => {
	it('highlights head commits', () => {
		const headRefs = {
			head: true,
			headBranch: 'main',
			localBranches: ['main'],
			remoteBranches: [],
			tags: [],
		};
		const plainRefs = { ...headRefs, head: false, headBranch: null };
		expect(commitRowClass({ refs: headRefs })).toBe('text-warning');
		expect(commitRowClass({ refs: plainRefs })).toBe('text-foreground');
	});
});
