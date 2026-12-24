import { describe, expect, it } from 'vitest';
import { aggregateBadges, aggregateDirBadges, badgeForFile } from './git-badges';

describe('badgeForFile', () => {
	it('maps conflict markers to conflicted', () => {
		expect(badgeForFile({ staged: 'U', unstaged: 'U', renamedFrom: null })).toBe('conflicted');
	});

	it('maps renames to renamed', () => {
		expect(badgeForFile({ staged: 'R', unstaged: '.', renamedFrom: 'a.ts' })).toBe('renamed');
	});

	it('maps untracked rows', () => {
		expect(badgeForFile({ staged: '?', unstaged: '?', renamedFrom: null })).toBe('untracked');
	});

	it('distinguishes added, deleted and modified', () => {
		expect(badgeForFile({ staged: 'A', unstaged: '.', renamedFrom: null })).toBe('added');
		expect(badgeForFile({ staged: '.', unstaged: 'D', renamedFrom: null })).toBe('deleted');
		expect(badgeForFile({ staged: 'M', unstaged: '.', renamedFrom: null })).toBe('modified');
	});
});

describe('aggregateBadges', () => {
	it('picks the most severe descendant level', () => {
		expect(aggregateBadges(['modified', 'untracked', 'deleted'])).toBe('deleted');
		expect(aggregateBadges(['untracked', 'renamed'])).toBe('renamed');
		expect(aggregateBadges([null, undefined])).toBeNull();
	});

	it('does not propagate deletions to directories', () => {
		expect(aggregateDirBadges(['deleted', 'modified'])).toBe('modified');
		expect(aggregateDirBadges(['deleted'])).toBeNull();
		expect(aggregateDirBadges(['untracked', 'added'])).toBe('added');
		expect(aggregateDirBadges(['conflicted', 'renamed'])).toBe('conflicted');
	});
});
