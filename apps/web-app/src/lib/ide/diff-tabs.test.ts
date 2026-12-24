import { describe, expect, it } from 'vitest';
import { diffEditable, diffKeyFor, diffSides } from './diff-tabs';

describe('diffSides', () => {
	it('maps working-tree bases onto HEAD plus worktree/staged sides', () => {
		expect(diffSides({ kind: 'unstaged' })).toEqual({
			left: { kind: 'commit', rev: 'HEAD' },
			right: { kind: 'worktree' },
		});
		expect(diffSides({ kind: 'staged' })).toEqual({
			left: { kind: 'commit', rev: 'HEAD' },
			right: { kind: 'staged' },
		});
	});

	it('maps commit and range bases onto two commit sides', () => {
		expect(diffSides({ kind: 'commit', commit: 'bbb', parent: 'aaa' })).toEqual({
			left: { kind: 'commit', rev: 'aaa' },
			right: { kind: 'commit', rev: 'bbb' },
		});
		expect(diffSides({ kind: 'range', from: 'main', to: 'feature' })).toEqual({
			left: { kind: 'commit', rev: 'main' },
			right: { kind: 'commit', rev: 'feature' },
		});
	});
});

describe('diffKeyFor', () => {
	it('keeps range and commit keys distinct per connection and path', () => {
		const rangeKey = diffKeyFor({
			path: 'a.ts',
			base: { kind: 'range', from: 'main', to: 'feature' },
			conn: '/repo',
		});
		expect(rangeKey).toBe('range:main..feature:/repo\na.ts');
		const commitKey = diffKeyFor({
			path: 'a.ts',
			base: { kind: 'commit', commit: 'bbb', parent: 'aaa' },
			conn: '/repo',
		});
		expect(commitKey).toBe('commit:aaa..bbb:/repo\na.ts');
	});
});

describe('diffEditable', () => {
	it('allows editing only the unstaged worktree side', () => {
		expect(diffEditable({ kind: 'unstaged' })).toBe(true);
		expect(diffEditable({ kind: 'staged' })).toBe(false);
		expect(diffEditable({ kind: 'commit', commit: 'bbb', parent: 'aaa' })).toBe(false);
		expect(diffEditable({ kind: 'range', from: 'main', to: 'feature' })).toBe(false);
	});
});
