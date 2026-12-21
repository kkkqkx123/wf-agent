import { describe, expect, it } from 'vitest';
import { hasDetailView, isNarrowWidth, NARROW_MAX_WIDTH } from './narrow';

describe('narrow layout helpers', () => {
	it('treats viewports below the desktop split as narrow', () => {
		expect(isNarrowWidth(320)).toBe(true);
		expect(isNarrowWidth(768)).toBe(true);
		expect(isNarrowWidth(1023)).toBe(true);
		expect(isNarrowWidth(NARROW_MAX_WIDTH)).toBe(false);
		expect(isNarrowWidth(1280)).toBe(false);
	});

	it('only panels with a main-view payload own a detail pane', () => {
		expect(hasDetailView('files')).toBe(true);
		expect(hasDetailView('conflicts')).toBe(true);
		expect(hasDetailView('commits')).toBe(true);
		expect(hasDetailView('remoteBranches')).toBe(true);
		expect(hasDetailView('tags')).toBe(true);
		expect(hasDetailView('reflog')).toBe(true);
		expect(hasDetailView('status')).toBe(false);
		expect(hasDetailView('branches')).toBe(false);
		expect(hasDetailView('remotes')).toBe(false);
		expect(hasDetailView('worktrees')).toBe(false);
		expect(hasDetailView('submodules')).toBe(false);
		expect(hasDetailView('stash')).toBe(false);
	});
});
