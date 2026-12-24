import { describe, expect, it } from 'vitest';
import { CLIENT_ONLY_ACTIONS, confirmTarget, parseToken } from './parse';

describe('parseToken', () => {
	it('prompts for the active context on empty input', () => {
		const result = parseToken('  ', 'files');
		expect(result.kind).toBe('empty');
		expect(result.preview).toContain('files');
	});

	it('lists context actions for the help token', () => {
		const result = parseToken('?', 'branches');
		expect(result.kind).toBe('help');
		expect(result.candidates).toContain('branch.checkout');
		expect(result.candidates).not.toContain('stage.toggle');
	});

	it('forwards colon-prefixed input as a terminal command', () => {
		const result = parseToken(':git status --short', 'files');
		expect(result).toEqual({ kind: 'command', preview: 'git status --short' });
	});

	it('resolves a single-char alias inside the context', () => {
		const result = parseToken('c', 'files');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('commit');
		expect(result.danger).toBe('recoverable');
	});

	it('falls back to prefix search when the alias misses', () => {
		const result = parseToken('z', 'files');
		expect(result.kind).toBe('prefix');
		expect(result.candidates).toEqual([]);
	});

	it('resolves the space alias without trimming it away', () => {
		const result = parseToken(' ', 'files');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('stage.toggle');
	});

	it('resolves space to checkout inside the branches context', () => {
		const result = parseToken(' ', 'branches');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('branch.checkout');
	});

	it('resolves multi-char aliases such as enter', () => {
		const result = parseToken('enter', 'submodules');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('submodule.enter');
	});

	it('resolves id suffixes such as hard for reset.hard', () => {
		const result = parseToken('hard', 'branches');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('reset.hard');
	});

	it('prefers the context when a multi-char prefix is ambiguous', () => {
		const result = parseToken('stash', 'stash');
		expect(result.kind).toBe('prefix');
		expect(result.candidates?.[0]).toBe('stash.pop');
	});

	it('resolves a multi-char prefix that matches exactly one action', () => {
		const result = parseToken('branch.check', 'branches');
		expect(result.kind).toBe('action');
		expect(result.action).toBe('branch.checkout');
	});

	it('resolves remote and tag keys inside their own panels', () => {
		expect(parseToken('a', 'remotes').action).toBe('remote.add');
		expect(parseToken('G', 'remotes').action).toBe('fetch');
		expect(parseToken('x', 'tags').action).toBe('tag.delete');
		expect(parseToken('reset.soft', 'reflog').action).toBe('reset.soft');
	});

	it('aligns push and pull with lazygit casing', () => {
		expect(parseToken('P', 'branches').action).toBe('push');
		expect(parseToken('p', 'branches').action).toBe('pull');
		expect(parseToken('g', 'reflog').kind).toBe('prefix');
	});

	it('resolves the force push full id and its confirm target', () => {
		expect(parseToken('push.force', 'branches').action).toBe('push.force');
		expect(confirmTarget('push.force', { remote: 'origin', branch: 'main' })).toBe('origin main');
	});
});

describe('confirmTarget', () => {
	it('uses the path for discards', () => {
		expect(confirmTarget('discard', { path: 'a.rs' })).toBe('a.rs');
	});

	it('uses the branch name for branch deletion', () => {
		expect(confirmTarget('branch.delete', { branch: 'feature' })).toBe('feature');
	});

	it('uses the tag name for tag deletion', () => {
		expect(confirmTarget('tag.delete', { tag: 'v1.0.0' })).toBe('v1.0.0');
	});

	it('joins remote and branch for pushes', () => {
		expect(confirmTarget('push', { remote: 'origin', branch: 'main' })).toBe('origin main');
		expect(confirmTarget('push', { remote: 'origin', branch: '' })).toBe('origin');
		expect(confirmTarget('push', {})).toBe('origin');
	});

	it('builds the stash reference for drops', () => {
		expect(confirmTarget('stash.drop', { index: '2' })).toBe('stash@{2}');
		expect(confirmTarget('stash.drop', {})).toBe('stash@{0}');
	});

	it('uses the fixed token for amend', () => {
		expect(confirmTarget('commit.amend', {})).toBe('amend');
	});

	it('uses the branch for rebase and remote/branch for remote branch actions', () => {
		expect(confirmTarget('branch.rebase', { onto: 'main', base: 'abc1234' })).toBe('main');
		expect(confirmTarget('remote-branch.delete', { remote: 'origin', branch: 'topic' })).toBe(
			'origin/topic',
		);
		expect(confirmTarget('remote-branch.rebase', { remote: 'origin', branch: 'main' })).toBe(
			'origin/main',
		);
		expect(confirmTarget('commit.amend-old', { commit: 'abc1234' })).toBe('abc1234');
	});
});

describe('CLIENT_ONLY_ACTIONS', () => {
	it('holds the view-only actions that never reach the server', () => {
		expect(CLIENT_ONLY_ACTIONS.has('focus')).toBe(true);
		expect(CLIENT_ONLY_ACTIONS.has('commit')).toBe(false);
	});
});
