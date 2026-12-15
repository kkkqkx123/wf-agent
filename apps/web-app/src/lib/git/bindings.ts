import { effectiveKeys, gitKeyOverride } from './keymap';

export type DangerLevel = 'readonly' | 'recoverable' | 'destructive' | 'history_rewrite';

export interface BindingItem {
	id: string;
	name: string;
	aliases: string[];
	hint: string;
	hidden: boolean;
	weight: number;
	danger: DangerLevel;
	params: string[];
	contexts: string[];
	legacyKey: string | null;
	nonPrintable: boolean;
	controlPriority: number;
}

type RawBinding = Omit<BindingItem, 'legacyKey' | 'nonPrintable' | 'controlPriority'>;

const SPACE_CONTROLS: Record<string, { legacyKey: string | null; controlPriority: number }> = {
	// Single-space actions show the space copy only; the extra key note would
	// duplicate it. Checkout keeps the second entry because it really has two
	// triggers. Submodule entry is a typed token, not the Enter key.
	'stage.toggle': { legacyKey: null, controlPriority: 95 },
	'branch.checkout': { legacyKey: '<space>', controlPriority: 85 },
	'worktree.switch': { legacyKey: null, controlPriority: 65 },
	'submodule.enter': { legacyKey: null, controlPriority: 60 },
};

/** History writes whose reflog undo restores HEAD without worktree loss.
 * Checkout only switches HEAD and hard reset destroys work, so neither
 * offers an Undo toast; history rewrites stay confirm-guarded without one. */
export const UNDO_TOAST_ACTIONS: ReadonlySet<string> = new Set([
	'commit',
	'commit.direct',
	'commit.revert',
	'commit.cherry-pick',
	'pull',
	'branch.merge',
	'branch.fast-forward',
]);

const RAW_BINDINGS: RawBinding[] = [
	// global
	{
		id: 'refresh',
		name: 'Refresh',
		aliases: ['r'],
		hint: 'r',
		hidden: false,
		weight: 100,
		danger: 'readonly',
		params: [],
		contexts: ['global'],
	},
	{
		id: 'undo',
		name: 'Undo',
		aliases: ['Z'],
		hint: 'Z',
		hidden: true,
		weight: 8,
		danger: 'recoverable',
		params: [],
		contexts: ['global'],
	},
	{
		id: 'redo',
		name: 'Redo',
		aliases: ['Y'],
		hint: 'Y',
		hidden: true,
		weight: 7,
		danger: 'recoverable',
		params: [],
		contexts: ['global'],
	},
	{
		id: 'focus',
		name: 'Focus filter',
		aliases: ['/', 'f'],
		hint: '/',
		hidden: true,
		weight: 10,
		danger: 'readonly',
		params: [],
		contexts: ['global'],
	},
	// files
	{
		id: 'stage.toggle',
		name: 'Toggle stage',
		aliases: [' '],
		hint: 'space',
		hidden: false,
		weight: 95,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'stage.path',
		name: 'Stage path',
		aliases: [],
		hint: 'stage.path',
		hidden: true,
		weight: 35,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'stage.all',
		name: 'Stage all',
		aliases: ['a'],
		hint: 'a',
		hidden: false,
		weight: 80,
		danger: 'recoverable',
		params: [],
		contexts: ['files'],
	},
	{
		id: 'commit',
		name: 'Commit',
		aliases: ['c'],
		hint: 'c',
		hidden: false,
		weight: 90,
		danger: 'recoverable',
		params: ['message'],
		contexts: ['files'],
	},
	{
		id: 'commit.direct',
		name: 'Commit direct',
		aliases: ['C'],
		hint: 'C',
		hidden: true,
		weight: 65,
		danger: 'recoverable',
		params: ['message'],
		contexts: ['files'],
	},
	{
		id: 'commit.amend',
		name: 'Amend',
		aliases: ['A'],
		hint: 'A',
		hidden: true,
		weight: 30,
		danger: 'history_rewrite',
		params: [],
		contexts: ['files'],
	},
	{
		id: 'discard',
		name: 'Discard',
		aliases: ['x'],
		hint: 'x',
		hidden: false,
		weight: 70,
		danger: 'destructive',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'stash.push',
		name: 'Stash',
		aliases: ['s'],
		hint: 's',
		hidden: false,
		weight: 75,
		danger: 'recoverable',
		params: ['message'],
		contexts: ['files'],
	},
	{
		id: 'unstage.all',
		name: 'Unstage all',
		aliases: ['u'],
		hint: 'u',
		hidden: true,
		weight: 40,
		danger: 'recoverable',
		params: [],
		contexts: ['files'],
	},
	{
		id: 'ignore',
		name: 'Ignore',
		aliases: ['i'],
		hint: 'i',
		hidden: true,
		weight: 5,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'stage.hunk',
		name: 'Stage hunk',
		aliases: ['h'],
		hint: 'h',
		hidden: false,
		weight: 70,
		danger: 'recoverable',
		params: ['path', 'hunkIndex'],
		contexts: ['files'],
	},
	{
		id: 'unstage.hunk',
		name: 'Unstage hunk',
		aliases: ['U'],
		hint: 'U',
		hidden: false,
		weight: 68,
		danger: 'recoverable',
		params: ['path', 'hunkIndex'],
		contexts: ['files'],
	},
	{
		id: 'stage.lines',
		name: 'Stage lines',
		aliases: ['L'],
		hint: 'L',
		hidden: true,
		weight: 60,
		danger: 'recoverable',
		params: ['path', 'hunkIndex', 'lines'],
		contexts: ['files'],
	},
	{
		id: 'unstage.lines',
		name: 'Unstage lines',
		aliases: ['K'],
		hint: 'K',
		hidden: true,
		weight: 58,
		danger: 'recoverable',
		params: ['path', 'hunkIndex', 'lines'],
		contexts: ['files'],
	},
	{
		id: 'discard.unstaged',
		name: 'Discard unstaged',
		aliases: [],
		hint: 'discard.unstaged',
		hidden: true,
		weight: 60,
		danger: 'destructive',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'discard.hunk',
		name: 'Discard hunk',
		aliases: ['D'],
		hint: 'D',
		hidden: false,
		weight: 65,
		danger: 'destructive',
		params: ['path', 'hunkIndex'],
		contexts: ['files'],
	},
	{
		id: 'file.blame',
		name: 'Blame lines',
		aliases: ['e'],
		hint: 'e',
		hidden: false,
		weight: 55,
		danger: 'readonly',
		params: ['path'],
		contexts: ['files'],
	},
	{
		id: 'file.tree',
		name: 'Toggle file tree',
		aliases: ['T'],
		hint: 'T',
		hidden: false,
		weight: 50,
		danger: 'readonly',
		params: [],
		contexts: ['files'],
	},
	{
		id: 'discard.lines',
		name: 'Discard lines',
		aliases: ['X'],
		hint: 'X',
		hidden: true,
		weight: 55,
		danger: 'destructive',
		params: ['path', 'hunkIndex', 'lines'],
		contexts: ['files'],
	},
	// submodules
	{
		id: 'submodule.init',
		name: 'Init submodule',
		aliases: ['i'],
		hint: 'i',
		hidden: false,
		weight: 55,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['submodules'],
	},
	{
		id: 'submodule.update',
		name: 'Update submodule',
		aliases: ['u'],
		hint: 'u',
		hidden: false,
		weight: 50,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['submodules'],
	},
	{
		id: 'submodule.add',
		name: 'Add submodule',
		aliases: ['n'],
		hint: 'n',
		hidden: false,
		weight: 45,
		danger: 'recoverable',
		params: ['path', 'url'],
		contexts: ['submodules'],
	},
	{
		id: 'submodule.remove',
		name: 'Remove submodule',
		aliases: ['d'],
		hint: 'd',
		hidden: false,
		weight: 40,
		danger: 'destructive',
		params: ['path'],
		contexts: ['submodules'],
	},
	{
		id: 'submodule.set-url',
		name: 'Set submodule URL',
		aliases: ['e'],
		hint: 'e',
		hidden: true,
		weight: 30,
		danger: 'recoverable',
		params: ['path', 'url'],
		contexts: ['submodules'],
	},
	{
		id: 'submodule.enter',
		name: 'Enter submodule',
		aliases: ['enter'],
		hint: 'enter',
		hidden: false,
		weight: 60,
		danger: 'readonly',
		params: ['path'],
		contexts: ['submodules'],
	},
	// worktrees
	{
		id: 'worktree.add',
		name: 'Add worktree',
		aliases: ['n'],
		hint: 'n',
		hidden: false,
		weight: 55,
		danger: 'recoverable',
		params: ['path', 'branch'],
		contexts: ['worktrees'],
	},
	{
		id: 'worktree.remove',
		name: 'Remove worktree',
		aliases: ['d'],
		hint: 'd',
		hidden: false,
		weight: 50,
		danger: 'destructive',
		params: ['path'],
		contexts: ['worktrees'],
	},
	{
		id: 'worktree.switch',
		name: 'Switch worktree',
		aliases: [' '],
		hint: 'space',
		hidden: false,
		weight: 65,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['worktrees'],
	},
	{
		id: 'worktree.open',
		name: 'Open worktree',
		aliases: ['o'],
		hint: 'o',
		hidden: false,
		weight: 45,
		danger: 'readonly',
		params: ['path'],
		contexts: ['worktrees'],
	},
	// commits
	{
		id: 'commit.revert',
		name: 'Revert',
		aliases: ['v'],
		hint: 'v',
		hidden: false,
		weight: 85,
		danger: 'recoverable',
		params: ['commit'],
		contexts: ['commits'],
	},
	{
		id: 'commit.cherry-pick',
		name: 'Cherry-pick',
		aliases: ['y'],
		hint: 'y',
		hidden: true,
		weight: 60,
		danger: 'recoverable',
		params: ['commit'],
		contexts: ['commits'],
	},
	{
		id: 'commit.reword',
		name: 'Reword',
		aliases: ['w'],
		hint: 'w',
		hidden: false,
		weight: 55,
		danger: 'history_rewrite',
		params: ['commit', 'message'],
		contexts: ['commits'],
	},
	{
		id: 'commit.squash',
		name: 'Squash',
		aliases: ['s'],
		hint: 's',
		hidden: false,
		weight: 50,
		danger: 'history_rewrite',
		params: ['base'],
		contexts: ['commits'],
	},
	{
		id: 'commit.fixup',
		name: 'Fixup',
		aliases: ['F'],
		hint: 'F',
		hidden: false,
		weight: 45,
		danger: 'history_rewrite',
		params: ['commit'],
		contexts: ['commits'],
	},
	{
		id: 'commit.drop',
		name: 'Drop',
		aliases: ['d'],
		hint: 'd',
		hidden: false,
		weight: 40,
		danger: 'history_rewrite',
		params: ['commit'],
		contexts: ['commits'],
	},
	{
		id: 'rebase.interactive',
		name: 'Edit rebase plan',
		aliases: [],
		hint: 'rebase.interactive',
		hidden: false,
		weight: 38,
		danger: 'history_rewrite',
		params: ['base', 'todo', 'message'],
		contexts: ['commits'],
	},
	{
		id: 'commit.to-branch',
		name: 'Branch at commit',
		aliases: ['b'],
		hint: 'b',
		hidden: true,
		weight: 55,
		danger: 'recoverable',
		params: ['commit', 'branch'],
		contexts: ['commits'],
	},
	{
		id: 'commit.to-tag',
		name: 'Tag at commit',
		aliases: ['t'],
		hint: 't',
		hidden: true,
		weight: 50,
		danger: 'recoverable',
		params: ['commit', 'tag'],
		contexts: ['commits'],
	},
	// branches
	{
		id: 'branch.checkout',
		name: 'Checkout',
		aliases: ['o', ' '],
		hint: 'o',
		hidden: false,
		weight: 85,
		danger: 'recoverable',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'branch.create',
		name: 'New branch',
		aliases: ['n'],
		hint: 'n',
		hidden: true,
		weight: 60,
		danger: 'recoverable',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'branch.delete',
		name: 'Delete branch',
		aliases: ['d'],
		hint: 'd',
		hidden: false,
		weight: 65,
		danger: 'destructive',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'push',
		name: 'Push',
		aliases: ['P'],
		hint: 'P',
		hidden: false,
		weight: 55,
		danger: 'destructive',
		params: ['remote', 'branch'],
		contexts: ['branches'],
	},
	{
		id: 'push.force',
		name: 'Force push (lease)',
		aliases: [],
		hint: 'push.force',
		hidden: true,
		weight: 20,
		danger: 'history_rewrite',
		params: ['remote', 'branch'],
		contexts: ['branches'],
	},
	{
		id: 'pull',
		name: 'Pull',
		aliases: ['p'],
		hint: 'p',
		hidden: false,
		weight: 50,
		danger: 'recoverable',
		params: ['remote', 'branch'],
		contexts: ['branches'],
	},
	{
		id: 'branch.merge',
		name: 'Merge',
		aliases: ['m'],
		hint: 'm',
		hidden: false,
		weight: 45,
		danger: 'recoverable',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'merge.continue',
		name: 'Continue merge',
		aliases: [],
		hint: 'merge.continue',
		hidden: false,
		weight: 46,
		danger: 'recoverable',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'merge.abort',
		name: 'Abort merge',
		aliases: [],
		hint: 'merge.abort',
		hidden: false,
		weight: 44,
		danger: 'destructive',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'rebase.continue',
		name: 'Continue rebase',
		aliases: [],
		hint: 'rebase.continue',
		hidden: false,
		weight: 46,
		danger: 'recoverable',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'rebase.abort',
		name: 'Abort rebase',
		aliases: [],
		hint: 'rebase.abort',
		hidden: false,
		weight: 44,
		danger: 'destructive',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'rebase.skip',
		name: 'Skip rebase commit',
		aliases: [],
		hint: 'rebase.skip',
		hidden: true,
		weight: 30,
		danger: 'destructive',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'cherry-pick.continue',
		name: 'Continue cherry-pick',
		aliases: [],
		hint: 'cherry-pick.continue',
		hidden: false,
		weight: 46,
		danger: 'recoverable',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'cherry-pick.abort',
		name: 'Abort cherry-pick',
		aliases: [],
		hint: 'cherry-pick.abort',
		hidden: false,
		weight: 44,
		danger: 'destructive',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'cherry-pick.skip',
		name: 'Skip cherry-pick commit',
		aliases: [],
		hint: 'cherry-pick.skip',
		hidden: true,
		weight: 30,
		danger: 'destructive',
		params: [],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'branch.rename',
		name: 'Rename',
		aliases: ['R'],
		hint: 'R',
		hidden: true,
		weight: 35,
		danger: 'recoverable',
		params: ['from', 'to'],
		contexts: ['branches'],
	},
	{
		id: 'branch.fast-forward',
		name: 'Fast-forward',
		aliases: ['F'],
		hint: 'F',
		hidden: true,
		weight: 30,
		danger: 'recoverable',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'branch.rebase',
		name: 'Rebase',
		aliases: ['e'],
		hint: 'e',
		hidden: true,
		weight: 25,
		danger: 'history_rewrite',
		params: ['onto'],
		contexts: ['branches'],
	},
	// remotes
	{
		id: 'remote.add',
		name: 'Add remote',
		aliases: ['a'],
		hint: 'a',
		hidden: false,
		weight: 60,
		danger: 'recoverable',
		params: ['name', 'url'],
		contexts: ['remotes'],
	},
	{
		id: 'remote.remove',
		name: 'Remove remote',
		aliases: ['D'],
		hint: 'D',
		hidden: false,
		weight: 55,
		danger: 'destructive',
		params: ['name'],
		contexts: ['remotes'],
	},
	{
		id: 'remote.set-url',
		name: 'Set remote URL',
		aliases: ['E'],
		hint: 'E',
		hidden: true,
		weight: 30,
		danger: 'recoverable',
		params: ['name', 'url'],
		contexts: ['remotes'],
	},
	{
		id: 'fetch',
		name: 'Fetch',
		aliases: ['G'],
		hint: 'G',
		hidden: false,
		weight: 70,
		danger: 'recoverable',
		params: ['remote'],
		contexts: ['remotes'],
	},
	// tags
	{
		id: 'tag.delete',
		name: 'Delete tag',
		aliases: ['x'],
		hint: 'x',
		hidden: false,
		weight: 55,
		danger: 'destructive',
		params: ['tag'],
		contexts: ['tags'],
	},
	{
		id: 'tag.push',
		name: 'Push tag',
		aliases: ['P'],
		hint: 'P',
		hidden: false,
		weight: 50,
		danger: 'destructive',
		params: ['tag', 'remote'],
		contexts: ['tags'],
	},
	{
		id: 'tag.checkout',
		name: 'Checkout tag',
		aliases: ['O'],
		hint: 'O',
		hidden: false,
		weight: 45,
		danger: 'recoverable',
		params: ['tag'],
		contexts: ['tags'],
	},
	// stash
	{
		id: 'stash.pop',
		name: 'Pop',
		aliases: ['p'],
		hint: 'p',
		hidden: false,
		weight: 90,
		danger: 'recoverable',
		params: ['index'],
		contexts: ['stash'],
	},
	{
		id: 'stash.apply',
		name: 'Apply',
		aliases: ['a'],
		hint: 'a',
		hidden: false,
		weight: 80,
		danger: 'recoverable',
		params: ['index'],
		contexts: ['stash'],
	},
	{
		id: 'stash.drop',
		name: 'Drop',
		aliases: ['d'],
		hint: 'd',
		hidden: false,
		weight: 65,
		danger: 'destructive',
		params: ['index'],
		contexts: ['stash'],
	},
	{
		id: 'stash.to-branch',
		name: 'Branch from stash',
		aliases: ['b'],
		hint: 'b',
		hidden: true,
		weight: 40,
		danger: 'recoverable',
		params: ['branch', 'index'],
		contexts: ['stash'],
	},
	{
		id: 'stash.rename',
		name: 'Rename stash',
		aliases: [],
		hint: 'stash.rename',
		hidden: false,
		weight: 60,
		danger: 'recoverable',
		params: ['index', 'message'],
		contexts: ['stash'],
	},
	{
		id: 'reset.soft',
		name: 'Reset soft',
		aliases: [],
		hint: 'reset.soft',
		hidden: true,
		weight: 45,
		danger: 'history_rewrite',
		params: ['commit'],
		contexts: ['commits', 'branches', 'reflog'],
	},
	{
		id: 'reset.mixed',
		name: 'Reset mixed',
		aliases: [],
		hint: 'reset.mixed',
		hidden: true,
		weight: 40,
		danger: 'history_rewrite',
		params: ['commit'],
		contexts: ['commits', 'branches', 'reflog'],
	},
	{
		id: 'reset.hard',
		name: 'Reset hard',
		aliases: [],
		hint: 'reset.hard',
		hidden: true,
		weight: 30,
		danger: 'destructive',
		params: ['commit'],
		contexts: ['commits', 'branches', 'reflog'],
	},
	{
		id: 'branch.set-upstream',
		name: 'Set upstream',
		aliases: ['u'],
		hint: 'u',
		hidden: true,
		weight: 45,
		danger: 'recoverable',
		params: ['branch', 'remote'],
		contexts: ['branches'],
	},
	{
		id: 'branch.unset-upstream',
		name: 'Unset upstream',
		aliases: [],
		hint: 'branch.unset-upstream',
		hidden: true,
		weight: 35,
		danger: 'recoverable',
		params: ['branch'],
		contexts: ['branches'],
	},
	{
		id: 'conflict.accept-ours',
		name: 'Accept ours',
		aliases: ['o'],
		hint: 'o',
		hidden: false,
		weight: 70,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'conflict.accept-theirs',
		name: 'Accept theirs',
		aliases: ['t'],
		hint: 't',
		hidden: false,
		weight: 65,
		danger: 'recoverable',
		params: ['path'],
		contexts: ['files', 'conflicts'],
	},
	{
		id: 'conflict.resolve-block',
		name: 'Resolve block',
		aliases: ['B'],
		hint: 'B',
		hidden: true,
		weight: 60,
		danger: 'recoverable',
		params: ['path', 'block', 'side'],
		contexts: ['files', 'conflicts'],
	},
];

function hydrate(raw: RawBinding): BindingItem {
	const space = SPACE_CONTROLS[raw.id];
	if (space) {
		return { ...raw, nonPrintable: true, ...space };
	}
	if (raw.aliases.length === 0) {
		return { ...raw, nonPrintable: true, legacyKey: null, controlPriority: raw.weight };
	}
	return { ...raw, nonPrintable: false, legacyKey: null, controlPriority: 0 };
}

const BINDINGS: BindingItem[] = RAW_BINDINGS.map(hydrate);

export const GIT_BINDINGS: BindingItem[] = BINDINGS;

/** Merge/rebase/cherry-pick lifecycle actions. They only make sense while
 * a merge, rebase or cherry-pick is in progress, so the control strip hides
 * them otherwise; the mid-operation banner and the key input still expose them. */
export const MID_OP_ACTIONS: ReadonlySet<string> = new Set([
	'merge.continue',
	'merge.abort',
	'rebase.continue',
	'rebase.abort',
	'rebase.skip',
	'cherry-pick.continue',
	'cherry-pick.abort',
	'cherry-pick.skip',
]);

export function bindingsFor(context: string): BindingItem[] {
	return BINDINGS.filter((b) => b.contexts.includes(context) || b.contexts.includes('global')).sort(
		(a, b) => b.weight - a.weight,
	);
}

export function visibleControls(
	context: string,
	limit = 6,
	includeMidOp = false,
): BindingItem[] {
	const scoped = bindingsFor(context).filter((b) => includeMidOp || !MID_OP_ACTIONS.has(b.id));
	const nonPrintable = scoped
		.filter((b) => b.nonPrintable)
		.sort((a, b) => b.controlPriority - a.controlPriority)
		.slice(0, 4);
	if (nonPrintable.length >= limit) return nonPrintable.slice(0, limit);
	const seen = new Set(nonPrintable.map((b) => b.id));
	const printable = scoped
		.filter((b) => !b.nonPrintable && !b.hidden)
		.sort((a, b) => b.weight - a.weight);
	const merged = [...nonPrintable];
	for (const item of printable) {
		if (seen.has(item.id)) continue;
		merged.push(item);
		if (merged.length >= limit) break;
	}
	return merged;
}

export function findBinding(id: string): BindingItem | undefined {
	return BINDINGS.find((b) => b.id === id);
}

/** Display key for a binding: the user override wins over the catalog hint. */
export function effectiveHint(binding: BindingItem): string {
	const override = gitKeyOverride(binding.id);
	if (override === undefined) return binding.hint;
	return override === ' ' ? 'space' : override;
}

/**
 * Bindings that would collide with `key` for `id` when keys are dispatched.
 * Global bindings are injected into every panel by `parseToken`, so two
 * actions compete whenever their context sets intersect or either is global.
 * Space is structural and never remappable, so it is excluded.
 */
function sharesDispatchScope(a: BindingItem, b: BindingItem): boolean {
	if (a.contexts.includes('global') || b.contexts.includes('global')) return true;
	return a.contexts.some((context) => b.contexts.includes(context));
}

export function gitKeyConflicts(id: string, key: string): BindingItem[] {
	if (key === ' ') return [];
	const target = findBinding(id);
	if (!target) return [];
	return BINDINGS.filter(
		(b) =>
			b.id !== id &&
			sharesDispatchScope(target, b) &&
			effectiveKeys(b.id, b.aliases).includes(key),
	);
}

export function checkDrift(registryIds: string[]): {
	unknown: string[];
	missing: string[];
} {
	const local = new Set(BINDINGS.map((b) => b.id));
	const remote = new Set(registryIds);
	return {
		unknown: [...remote].filter((id) => !local.has(id)),
		missing: [...local].filter((id) => !remote.has(id)),
	};
}
