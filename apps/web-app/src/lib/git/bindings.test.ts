import { describe, expect, it } from 'vitest';
import {
	GIT_BINDINGS,
	MID_OP_ACTIONS,
	UNDO_TOAST_ACTIONS,
	bindingsFor,
	checkDrift,
	findBinding,
	visibleControls,
} from './bindings';

describe('git bindings', () => {
	it('keeps action ids unique', () => {
		const ids = GIT_BINDINGS.map((b) => b.id);
		expect(new Set(ids).size).toBe(ids.length);
	});

	it('keeps aliases unique inside each context', () => {
		const contexts = new Set(GIT_BINDINGS.flatMap((b) => b.contexts));
		for (const context of contexts) {
			const scoped = GIT_BINDINGS.filter(
				(b) => b.contexts.includes(context) || b.contexts.includes('global'),
			);
			const aliases = scoped.flatMap((b) => b.aliases);
			const duplicates = aliases.filter((alias, index) => aliases.indexOf(alias) !== index);
			expect(duplicates, `duplicate aliases in ${context}`).toEqual([]);
		}
	});

	it('declares a known danger level for every binding', () => {
		for (const binding of GIT_BINDINGS) {
			expect(['readonly', 'recoverable', 'destructive', 'history_rewrite']).toContain(
				binding.danger,
			);
		}
	});

	it('returns global bindings for every context and sorts by weight', () => {
		const items = bindingsFor('files');
		expect(items.map((b) => b.id)).toContain('refresh');
		const weights = items.map((b) => b.weight);
		expect([...weights].sort((a, b) => b - a)).toEqual(weights);
	});

	it('derives controls from non-printable priority then visible bindings', () => {
		const controls = visibleControls('files', 6);
		expect(controls.length).toBeLessThanOrEqual(6);
		expect(controls.length).toBeGreaterThan(0);
		const nonPrintable = controls.filter((c) => c.nonPrintable);
		expect(nonPrintable.length).toBeGreaterThan(0);
		expect(nonPrintable.every((c) => c.controlPriority > 0)).toBe(true);
		const printable = controls.filter((c) => !c.nonPrintable);
		expect(printable.every((c) => !c.hidden)).toBe(true);
		expect(controls[0]?.nonPrintable).toBe(true);
	});

	it('marks space and enter bindings as non-printable controls', () => {
		const toggle = findBinding('stage.toggle');
		expect(toggle?.nonPrintable).toBe(true);
		expect(toggle?.legacyKey).toBeNull();
		const checkout = findBinding('branch.checkout');
		expect(checkout?.nonPrintable).toBe(true);
		expect(checkout?.legacyKey).toBe('<space>');
		const switchEntry = findBinding('worktree.switch');
		expect(switchEntry?.nonPrintable).toBe(true);
		expect(switchEntry?.legacyKey).toBeNull();
		const enter = findBinding('submodule.enter');
		expect(enter?.nonPrintable).toBe(true);
		expect(enter?.legacyKey).toBeNull();
		const emptyAlias = findBinding('stash.rename');
		expect(emptyAlias?.nonPrintable).toBe(true);
		expect(emptyAlias?.controlPriority).toBeGreaterThan(0);
	});

	it('keeps printable bindings without control metadata', () => {
		expect(findBinding('refresh')?.nonPrintable).toBe(false);
		expect(findBinding('refresh')?.legacyKey).toBeNull();
	});

	it('keeps single-key display honest without duplicated key notes', () => {
		// Single-space actions display the space copy only; only checkout
		// really has two triggers and keeps the second note.
		expect(findBinding('stage.toggle')?.legacyKey).toBeNull();
		expect(findBinding('worktree.switch')?.legacyKey).toBeNull();
		expect(findBinding('branch.checkout')?.legacyKey).toBe('<space>');
		// `enter` is a typed token, not the Enter key.
		expect(findBinding('submodule.enter')?.legacyKey).toBeNull();
	});

	it('shows the actual key: hint matches the bound alias', () => {
		for (const binding of GIT_BINDINGS) {
			if (binding.aliases.length === 1 && binding.aliases[0] === ' ') {
				expect(binding.hint).toBe('space');
				continue;
			}
			if (binding.aliases.length > 0) {
				expect(
					binding.aliases.includes(binding.hint),
					`${binding.id} shows ${binding.hint} but binds ${binding.aliases.join(',')}`,
				).toBe(true);
			} else {
				expect(binding.hint).toBe(binding.id);
				expect(binding.legacyKey).toBeNull();
			}
		}
	});

	it('gives remotes, tags and reflog their own panel bindings', () => {
		for (const panel of ['remotes', 'tags', 'reflog'] as const) {
			const local = bindingsFor(panel).filter((b) => b.contexts.includes(panel));
			expect(local.length, `${panel} has no local bindings`).toBeGreaterThan(0);
		}
		expect(findBinding('remote.add')?.contexts).toContain('remotes');
		expect(findBinding('remote.add')?.contexts).not.toContain('branches');
		expect(findBinding('tag.delete')?.contexts).toContain('tags');
		expect(findBinding('tag.delete')?.contexts).not.toContain('branches');
		expect(findBinding('fetch')?.contexts).toContain('remotes');
		expect(findBinding('reset.soft')?.contexts).toContain('reflog');
	});

	it('covers remote branch panel, range selection and history surgery bindings', () => {
		const local = bindingsFor('remoteBranches').filter((b) => b.contexts.includes('remoteBranches'));
		expect(local.map((b) => b.id)).toEqual(
			expect.arrayContaining([
				'remote-branch.checkout',
				'remote-branch.delete',
				'remote-branch.merge',
				'remote-branch.rebase',
				'remote-branch.set-upstream',
				'fetch',
			]),
		);
		expect(findBinding('range.toggle')?.aliases).toContain('v');
		expect(findBinding('commit.fixup')?.aliases).toEqual(['f']);
		expect(findBinding('commit.fixup-create')?.aliases).toEqual(['F']);
		expect(findBinding('commit.autosquash')?.aliases).toEqual(['S']);
		expect(findBinding('commit.amend-old')?.aliases).toEqual(['A']);
		expect(findBinding('rebase.mark-base')?.aliases).toEqual(['B']);
		expect(findBinding('commit.revert')?.aliases).toEqual(['t']);
	});

	it('keeps force push dialog-only in the typed tier', () => {
		const spec = findBinding('push.force');
		expect(spec?.aliases).toEqual([]);
		expect(spec?.danger).toBe('history_rewrite');
		expect(spec?.contexts).toContain('branches');
		expect(spec?.hint).toBe('push.force');
	});

	it('aligns push and pull with lazygit casing and keeps reset typed', () => {
		expect(findBinding('push')?.aliases).toEqual(['P']);
		expect(findBinding('push')?.hint).toBe('P');
		expect(findBinding('pull')?.aliases).toEqual(['p']);
		expect(findBinding('pull')?.hint).toBe('p');
		expect(findBinding('reset.soft')?.aliases).toEqual([]);
		expect(findBinding('reset.soft')?.hint).toBe('reset.soft');
	});

	it('reports drift in both directions', () => {
		const drift = checkDrift(['refresh', 'unknown.action']);
		expect(drift.unknown).toEqual(['unknown.action']);
		expect(drift.missing.length).toBeGreaterThan(0);
		expect(drift.missing).not.toContain('refresh');
	});

	it('reports an empty drift when the registry matches the bindings', () => {
		const drift = checkDrift(GIT_BINDINGS.map((b) => b.id));
		expect(drift.unknown).toEqual([]);
		expect(drift.missing).toEqual([]);
	});

	it('finds a binding by id', () => {
		expect(findBinding('push')?.danger).toBe('destructive');
		expect(findBinding('nope')).toBeUndefined();
	});

	it('keeps view-only focus actions parameter-free', () => {
		expect(findBinding('focus')?.params).toEqual([]);
	});

	it('offers undo only for reversible history writes', () => {
		expect([...UNDO_TOAST_ACTIONS]).toEqual(
			expect.arrayContaining(['commit', 'commit.revert', 'branch.merge', 'branch.fast-forward']),
		);
		expect(UNDO_TOAST_ACTIONS.has('branch.checkout')).toBe(false);
		expect(UNDO_TOAST_ACTIONS.has('reset.soft')).toBe(false);
		expect(UNDO_TOAST_ACTIONS.has('reset.mixed')).toBe(false);
		expect(UNDO_TOAST_ACTIONS.has('reset.hard')).toBe(false);
	});

	it('hides mid-operation actions from the control strip unless excluded', () => {
		const plain = visibleControls('files').map((b) => b.id);
		for (const id of MID_OP_ACTIONS) expect(plain).not.toContain(id);
		const midOp = visibleControls('files', 6, true).map((b) => b.id);
		expect(midOp).toContain('merge.continue');
	});
});
