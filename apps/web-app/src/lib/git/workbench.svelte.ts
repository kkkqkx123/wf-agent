import { tick } from 'svelte';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { toasts } from '#lib/stores/toast.svelte';
import { ui } from '#lib/stores/ui.svelte';
import { t } from '#lib/i18n';
import { git as gitStore } from '#lib/stores/git.svelte';
import { live } from '#lib/stores/live.svelte';
import { hasDetailView, isNarrowWidth } from '#lib/git/narrow';
import { setDirectory } from '#lib/api/workspace';
import {
	getBlame,
	getCommitFiles,
	getDiff,
	getDiffRange,
	getMeta,
	getRegistry,
	getStagedDiff,
	getStatus,
	listBranches,
	listCommits,
	listFiles,
	listReflog,
	listRemotes,
	listStash,
	listSubmodules,
	listTags,
	listWorktrees,
	runAction,
	type BlameLine,
	type BranchEntry,
	type CommitEntry,
	type CommitFileEntry,
	type GitFile,
	type ReflogEntry,
	type RegistryEntry,
	type RemoteEntry,
	type RepoMeta,
	type StashEntry,
	type StatusCounts,
	type SubmoduleEntry,
	type TagEntry,
	type WorktreeEntry,
} from '#lib/services/git';
import { checkDrift, UNDO_TOAST_ACTIONS, visibleControls } from '#lib/git/bindings';
import type { DiffFile, DiffLine } from '#lib/types/diff';
import { CLIENT_ONLY_ACTIONS, confirmTarget, parseToken } from '#lib/git/parse';
import { copyPlainText } from '#lib/utils/clipboard';

export const PANELS = [
	{ id: 'status', label: t('domain.git.panelStatus') },
	{ id: 'files', label: t('domain.git.panelFiles') },
	{ id: 'conflicts', label: t('domain.git.panelConflicts') },
	{ id: 'worktrees', label: t('domain.git.panelWorktrees') },
	{ id: 'submodules', label: t('domain.git.panelSubmodules') },
	{ id: 'branches', label: t('domain.git.panelBranches') },
	{ id: 'remoteBranches', label: t('domain.git.panelRemoteBranches') },
	{ id: 'remotes', label: t('domain.git.remotes') },
	{ id: 'tags', label: t('domain.git.tags') },
	{ id: 'commits', label: t('domain.git.panelCommits') },
	{ id: 'reflog', label: t('domain.git.panelReflog') },
	{ id: 'stash', label: t('domain.git.panelStash') },
] as const;

export type PanelId = (typeof PANELS)[number]['id'];

export interface PanelGroup {
	id: string;
	panels: PanelId[];
}

/** Side panel groups mirroring the lazygit default sidebar layout. Conflicts
 * shares the file selection and sits right after files. */
export const PANEL_GROUPS: PanelGroup[] = [
	{ id: 'status', panels: ['status'] },
	{ id: 'workspace', panels: ['files', 'conflicts', 'worktrees', 'submodules'] },
	{ id: 'refs', panels: ['branches', 'remoteBranches', 'remotes', 'tags'] },
	{ id: 'history', panels: ['commits', 'reflog'] },
	{ id: 'stash', panels: ['stash'] },
];

/** Keyboard panel cycling order across the board. Status stays visible but never takes panel focus. Secondary panels (worktrees, submodules, remotes, tags, reflog) stay reachable through `g` jumps and pointer selection. */
export const PRIMARY_PANELS: PanelId[] = ['files', 'conflicts', 'branches', 'commits', 'stash'];
export const PANEL_ORDER: PanelId[] = [...PRIMARY_PANELS];

export function groupForPanel(panel: PanelId): PanelGroup {
	return PANEL_GROUPS.find((group) => group.panels.includes(panel)) ?? PANEL_GROUPS[0];
}

/** Actions whose stderr streams as GitProgress events while the call is in flight. */
const STREAMED_ACTIONS: ReadonlySet<string> = new Set(['push', 'push.force', 'pull', 'fetch']);

export type MainViewMode = 'diff' | 'staging' | 'commitFiles' | 'blame';

/** Focus-driven screen mode for the git layout. */
export type GitLayoutFocus = 'none' | 'board' | 'main' | 'terminal';

export function defaultViewModeForPanel(panel: PanelId): MainViewMode {
	if (panel === 'commits') return 'commitFiles';
	return 'diff';
}

export function isViewModeValidForPanel(mode: MainViewMode, panel: PanelId): boolean {
	if (panel === 'files' || panel === 'conflicts')
		return mode === 'diff' || mode === 'staging' || mode === 'blame';
	if (panel === 'commits') return mode === 'diff' || mode === 'commitFiles';
	return mode === 'diff';
}

export interface ActionLogEntry {
	seq: number;
	action: string;
	summary: string;
	result: string;
}

export const PARAM_LABELS: Record<string, string> = {
	message: 'Message',
	branch: 'Branch',
	remote: 'Remote',
	path: 'Path',
	commit: 'Commit',
	commits: 'Commits',
	base: 'Base commit',
	onto: 'Onto',
	from: 'From',
	to: 'To',
	tag: 'Tag',
	index: 'Stash index',
	query: 'Query',
	hunkIndex: 'Hunk',
	lines: 'Lines',
	block: 'Block',
	side: 'Side',
};

export const PARAM_DEFAULTS: Record<string, Record<string, string>> = {
	push: { remote: 'origin' },
	'push.force': { remote: 'origin' },
	pull: { remote: 'origin' },
};

/** Actions that must pass an explicit confirm dialog. The client echoes
 * the exact target, so the server-side exact-match check still holds without
 * asking the user to retype it. */
export const CONFIRM_DANGERS = new SvelteSet(['destructive', 'history_rewrite']);
/** Actions that additionally require typing the exact target. */
export const GUARDED_DANGERS = new SvelteSet(['history_rewrite']);

/** Hunk and line actions whose target resolves from staging focus or the line selection. */
const HUNK_GUIDED_ACTIONS: ReadonlySet<string> = new Set([
	'stage.hunk',
	'unstage.hunk',
	'stage.lines',
	'unstage.lines',
	'discard.hunk',
	'discard.lines',
]);

/** Reverse staging actions for toast shortcuts; history undo does not apply to the index. */
const STAGING_REVERSE: Record<string, string> = {
	'stage.toggle': 'unstage.all',
	'stage.all': 'unstage.all',
	'stage.hunk': 'unstage.hunk',
	'stage.lines': 'unstage.lines',
	'unstage.all': 'stage.all',
	'unstage.hunk': 'stage.hunk',
	'unstage.lines': 'stage.lines',
};

/** Rejection text git emits when the remote tip has moved past the local one. */
function isNonFastForward(message: string): boolean {
	const text = message.toLowerCase();
	return (
		text.includes('non-fast-forward') ||
		text.includes('[rejected]') ||
		text.includes('fetch first') ||
		text.includes('behind')
	);
}

/** Split flattened diff rows back into per-hunk content rows (meta rows are boundaries). */
export function hunksOfDiffFile(file: DiffFile): DiffLine[][] {
	const hunks: DiffLine[][] = [];
	let current: DiffLine[] | null = null;
	for (const line of file.lines) {
		if (line.type === 'meta') {
			if (current) hunks.push(current);
			current = [];
		} else if (current) {
			current.push(line);
		}
	}
	if (current) hunks.push(current);
	return hunks;
}

/** Inclusive visible-row slice between an anchor and target for range selection. */
export function rangeSlice(ids: string[], anchor: string, target: string): string[] {
	const a = ids.indexOf(anchor);
	const b = ids.indexOf(target);
	if (a < 0 || b < 0) return [];
	const start = Math.min(a, b);
	const end = Math.max(a, b);
	return ids.slice(start, end + 1);
}

/** Case-insensitive substring match across one or more fields. */
export function matchesFilter(query: string, ...values: string[]): boolean {
	const needle = query.trim().toLowerCase();
	if (!needle) return true;
	return values.some((value) => value.toLowerCase().includes(needle));
}

/** Selectable content indices inside one hunk (added or removed rows only). */
export function selectableIndices(rows: DiffLine[]): number[] {
	const out: number[] = [];
	rows.forEach((row, idx) => {
		if (row.type === 'add' || row.type === 'del') out.push(idx);
	});
	return out;
}

export type StagingSide = 'unstaged' | 'staged';

export class GitWorkbench {
	panel = $state<PanelId>('files');
	viewMode = $state<MainViewMode>('diff');
	meta = $state<RepoMeta | null>(null);
	status = $state<StatusCounts | null>(null);
	files = $state<GitFile[]>([]);
	branches = $state<BranchEntry[]>([]);
	commits = $state<CommitEntry[]>([]);
	commitsOffset = $state(0);
	commitsHasMore = $state(false);
	commitsLoading = $state(false);
	reflogs = $state<ReflogEntry[]>([]);
	stash = $state<StashEntry[]>([]);
	diff = $state<DiffFile[]>([]);
	stagedDiff = $state<DiffFile[]>([]);
	commitFiles = $state<CommitFileEntry[]>([]);
	commitFileDiffPath = $state<string | null>(null);
	remotes = $state<RemoteEntry[]>([]);
	tags = $state<TagEntry[]>([]);
	worktrees = $state<WorktreeEntry[]>([]);
	submodules = $state<SubmoduleEntry[]>([]);
	loading = $state(false);
	/** Background refetch in flight; content and focus stay put, unlike `loading`. */
	refreshing = $state(false);
	loadError = $state<string | null>(null);
	noRepo = $state(false);
	liveDirty = $state(false);
	private stopLive: (() => void) | null = null;

	/** Line selection keyed by path then side:hunk, keeping unstaged and staged hunk indices independent. */
	lineSelection = $state<Record<string, Record<string, number[]>>>({});
	/** Blame rows for the selected file; loaded when the blame view opens. */
	blameLines = $state<BlameLine[]>([]);
	blameLoading = $state(false);
	/** File tree presentation for the files panel; collapsed dirs hide children. */
	treeEnabled = $state(false);
	collapsedDirs = $state<string[]>([]);
	/** Network progress stream state, keyed by the in-flight operation. */
	progressKey = $state<string | null>(null);
	progressLines = $state<string[]>([]);
	private stopProgress: (() => void) | null = null;

	/** Latest streamed line while a network action runs; null otherwise. */
	progressLatest = $derived(
		this.progressKey && this.progressLines.length > 0
			? this.progressLines[this.progressLines.length - 1]
			: null,
	);

	/** Subscribe to GitProgress bus events for one network operation. */
	private startProgress(action: string): string {
		this.stopProgress?.();
		const key = `${action}-${Date.now().toString(36)}-${Math.floor(Math.random() * 0xffff).toString(36)}`;
		this.progressKey = key;
		this.progressLines = [];
		this.stopProgress = live.subscribe((event) => {
			if (event.type !== 'GIT_PROGRESS' || this.progressKey !== key) return;
			let meta: { progress_key?: unknown; line?: unknown; done?: unknown } = {};
			try {
				meta = JSON.parse(event.payload) as typeof meta;
			} catch {
				return;
			}
			if (meta.progress_key !== key) return;
			if (typeof meta.line === 'string' && meta.line !== '') {
				this.progressLines = [...this.progressLines, meta.line].slice(-30);
			}
			if (meta.done === true) this.finishProgress(key);
		});
		return key;
	}

	/** Stop the progress stream; the tail stays in the command log. */
	private finishProgress(key: string): void {
		if (this.progressKey !== key) return;
		this.stopProgress?.();
		this.stopProgress = null;
		this.progressKey = null;
		if (this.progressLines.length > 0) {
			this.pushActionLog('progress', {}, this.progressLines.slice(-5).join(' | '));
		}
	}

	/** Switch the whole app workspace after a context-moving action. */
	private switchWorkspace(directory: string, action: string): void {
		try {
			setDirectory(directory);
		} catch (e) {
			toasts.error(
				t('domain.git.actionFailedTitle'),
				e instanceof Error ? e.message : String(directory),
			);
			return;
		}
		toasts.push({
			title: t('domain.git.switchedDirectory'),
			description: directory,
			tone: 'success',
			timeout: 5000,
		});
		this.pushActionLog(action, {}, directory);
	}
	/** Marked base commit for `git rebase --onto`; cleared after a successful rebase. */
	rebaseBase = $state<string | null>(null);
	/** List-level range selection: active panel, anchor row and selected row ids per panel. */
	rangePanel = $state<PanelId | null>(null);
	rangeAnchor = $state<string | null>(null);
	rangeSelections = $state<Record<PanelId, string[]>>({
		status: [],
		files: [],
		conflicts: [],
		worktrees: [],
		submodules: [],
		branches: [],
		remoteBranches: [],
		remotes: [],
		tags: [],
		commits: [],
		reflog: [],
		stash: [],
	});
	/** Interactive rebase plan dialog state. */
	todoOpen = $state(false);
	todoBase = $state('');
	todoRows = $state<{ commit: string; subject: string; command: string }[]>([]);
	todoMessage = $state('');
	actionLog = $state<ActionLogEntry[]>([]);
	private actionSeq = 0;
	private diffRequest = 0;

	registry = $state<RegistryEntry[]>([]);
	/** Registry/binding drift from the first registry load, kept for a persistent status hint. */
	registryDrift = $state<{ unknown: string[]; missing: string[] } | null>(null);
	filters = $state<Record<PanelId, string>>({
		status: '',
		files: '',
		conflicts: '',
		worktrees: '',
		submodules: '',
		branches: '',
		remoteBranches: '',
		remotes: '',
		tags: '',
		commits: '',
		reflog: '',
		stash: '',
	});

	token = $state('');
	/** Whether a `g` panel jump is awaiting its second key. */
	pendingJump = $state(false);
	terminalOpen = $state(false);
	layoutFocus = $state<GitLayoutFocus>('none');
	/** Narrow layouts show the board and the detail pane one at a time. */
	detailPane = $state(false);
	narrowLayout = $derived(isNarrowWidth(ui.viewportWidth));
	/** Last colon command copied for manual terminal paste; shown as a hint bar. */
	pendingTerminalCommand = $state<string | null>(null);

	dialogAction = $state<string | null>(null);
	dialogOpen = $state(false);
	dialogValues = $state<Record<string, string>>({});
	dialogConfirm = $state('');
	helpOpen = $state(false);

	tokenResult = $derived(parseToken(this.token, this.panel));
	isMidOperation = $derived(
		Boolean(this.meta?.mergeHead || this.meta?.rebaseHead || this.meta?.cherryPickHead),
	);
	midOperationKind = $derived(
		this.meta?.mergeHead
			? ('merge' as const)
			: this.meta?.rebaseHead
				? ('rebase' as const)
				: this.meta?.cherryPickHead
					? ('cherry-pick' as const)
					: null,
	);
	controls = $derived(visibleControls(this.panel, 6, this.isMidOperation));
	filterQuery = $derived(this.filters[this.panel]);
	visibleFiles = $derived(this.files.filter((f) => matchesFilter(this.filterQuery, f.path)));
	visibleConflicts = $derived(
		this.files
			.filter((f) => f.kind === 'conflicted')
			.filter((f) => matchesFilter(this.filterQuery, f.path)),
	);
	visibleBranches = $derived(
		this.branches.filter((b) =>
			matchesFilter(this.filterQuery, b.name, b.commit, b.subject, b.upstream ?? ''),
		),
	);
	remoteBranches = $derived(
		this.remotes.flatMap((remote) =>
			(remote.branches ?? [])
				.filter((branch) => branch !== 'HEAD' && branch !== '')
				.map((branch) => ({
					remote: remote.name,
					branch,
					name: `${remote.name}/${branch}`,
				})),
		),
	);
	visibleRemoteBranches = $derived(
		this.remoteBranches.filter((entry) =>
			matchesFilter(this.filterQuery, entry.name, entry.remote, entry.branch),
		),
	);
	visibleRemotes = $derived(
		this.remotes.filter((r) => matchesFilter(this.filterQuery, r.name, r.url)),
	);
	visibleTags = $derived(
		this.tags.filter((t) => matchesFilter(this.filterQuery, t.name, t.commit, t.message)),
	);
	visibleCommits = $derived(
		this.commits.filter((c) =>
			matchesFilter(this.filterQuery, c.subject, c.shortId, c.author, c.body, c.id),
		),
	);
	visibleReflogs = $derived(
		this.reflogs.filter((r) => matchesFilter(this.filterQuery, r.message, r.shortId, r.selector)),
	);
	visibleStash = $derived(
		this.stash.filter((s) => matchesFilter(this.filterQuery, s.message, s.name, String(s.index))),
	);
	visibleWorktrees = $derived(
		this.worktrees.filter((w) => matchesFilter(this.filterQuery, w.path, w.branch, w.commit)),
	);
	visibleSubmodules = $derived(
		this.submodules.filter((s) => matchesFilter(this.filterQuery, s.path, s.commit, s.status)),
	);
	/** Board rows for the files panel: flat paths, or directory-grouped
	 * rows when the tree is on. Directory rows carry `dir:` ids; a dir (or
	 * any ancestor) in `collapsedDirs` hides its children. */
	fileTreeRows = $derived.by((): { id: string; depth: number; isDir: boolean; path: string }[] => {
		const files = [...this.visibleFiles].sort((a, b) => (a.path < b.path ? -1 : 1));
		if (!this.treeEnabled) {
			return files.map((f) => ({ id: f.path, depth: 0, isDir: false, path: f.path }));
		}
		const collapsed = new SvelteSet(this.collapsedDirs);
		const hidden = (dir: string): boolean => {
			if (collapsed.has(dir)) return true;
			const slash = dir.lastIndexOf('/');
			return slash > 0 ? hidden(dir.slice(0, slash)) : false;
		};
		const rows: { id: string; depth: number; isDir: boolean; path: string }[] = [];
		const seen = new SvelteSet<string>();
		for (const file of files) {
			const slash = file.path.lastIndexOf('/');
			const dir = slash < 0 ? '' : file.path.slice(0, slash);
			if (dir !== '') {
				const parts = dir.split('/');
				for (let i = 1; i <= parts.length; i += 1) {
					const sub = parts.slice(0, i).join('/');
					if (seen.has(sub)) continue;
					seen.add(sub);
					const parent = sub.includes('/') ? sub.slice(0, sub.lastIndexOf('/')) : '';
					if (parent !== '' && hidden(parent)) continue;
					rows.push({ id: `dir:${sub}`, depth: i - 1, isDir: true, path: sub });
				}
				if (hidden(dir)) continue;
			}
			rows.push({
				id: file.path,
				depth: dir === '' ? 0 : dir.split('/').length,
				isDir: false,
				path: file.path,
			});
		}
		return rows;
	});
	dialogSpec = $derived(
		this.dialogAction ? this.registry.find((entry) => entry.id === this.dialogAction) : undefined,
	);
	dialogNeedsConfirm = $derived(
		this.dialogSpec ? CONFIRM_DANGERS.has(this.dialogSpec.danger) : false,
	);
	dialogNeedsTypedConfirm = $derived(
		this.dialogSpec ? GUARDED_DANGERS.has(this.dialogSpec.danger) : false,
	);
	dialogTarget = $derived(
		this.dialogAction ? confirmTarget(this.dialogAction, this.dialogValues) : '',
	);
	dialogConfirmMatches = $derived(
		this.dialogConfirm.trim() === this.dialogTarget && this.dialogTarget !== '',
	);
	dialogParams = $derived(this.dialogSpec?.params ?? []);
	dialogCanSubmit = $derived(
		(!this.dialogNeedsConfirm || this.dialogTarget !== '') &&
			(!this.dialogNeedsTypedConfirm || this.dialogConfirmMatches),
	);
	selection = $derived(gitStore.selectionFor(this.panel));
	selectedFileEntry = $derived(
		gitStore.selectedFile
			? (this.files.find((f) => f.path === gitStore.selectedFile) ?? null)
			: null,
	);
	isSelectedConflicted = $derived(this.selectedFileEntry?.kind === 'conflicted');
	selectionSize = $derived(
		Object.values(this.lineSelection).reduce(
			(total, byHunk) => total + Object.values(byHunk).reduce((sum, rows) => sum + rows.length, 0),
			0,
		),
	);
	rangeCount = $derived(
		this.rangePanel === this.panel ? (this.rangeSelections[this.panel]?.length ?? 0) : 0,
	);

	/** Attach the live subscription and do the initial load. Initial keyboard
	 * focus belongs to the board (see +page.svelte); the key input is focused
	 * explicitly via Ctrl+/ or the status bar so it never swallows single keys. */
	start(): void {
		this.stopLive = gitStore.subscribeLive(() => {
			if (this.loading) this.liveDirty = true;
			else void this.reload();
		});
		void this.reload();
	}

	/** Detach the live subscription. */
	stop(): void {
		this.stopLive?.();
		this.stopLive = null;
	}

	/**
	 * Visible row ids for a panel, derived from the panel's own filter and
	 * data. This is the single source for keyboard row navigation; rendering
	 * order in GitBoard must mirror it.
	 */
	rowIdsFor(panel: PanelId): string[] {
		const query = this.filters[panel];
		const match = (...values: string[]): boolean => matchesFilter(query, ...values);
		switch (panel) {
			case 'files':
				return this.fileTreeRows.map((row) => row.id);
			case 'conflicts':
				return this.visibleConflicts.map((file) => file.path);
			case 'worktrees':
				return this.worktrees
					.filter((entry) => match(entry.path, entry.branch, entry.commit))
					.map((entry) => entry.path);
			case 'submodules':
				return this.submodules
					.filter((entry) => match(entry.path, entry.commit, entry.status))
					.map((entry) => entry.path);
			case 'branches':
				return this.branches
					.filter((branch) =>
						match(branch.name, branch.commit, branch.subject, branch.upstream ?? ''),
					)
					.map((branch) => branch.name);
			case 'remoteBranches':
				return this.remoteBranches
					.filter((entry) => match(entry.name, entry.remote, entry.branch))
					.map((entry) => entry.name);
			case 'remotes':
				return this.remotes
					.filter((remote) => match(remote.name, remote.url))
					.map((remote) => remote.name);
			case 'tags':
				return this.tags
					.filter((tag) => match(tag.name, tag.commit, tag.message))
					.map((tag) => tag.name);
			case 'commits':
				return this.commits
					.filter((commit) =>
						match(commit.subject, commit.shortId, commit.author, commit.body, commit.id),
					)
					.map((commit) => commit.id);
			case 'reflog':
				return this.reflogs
					.filter((entry) => match(entry.message, entry.shortId, entry.selector))
					.map((entry) => entry.selector);
			case 'stash':
				return this.stash
					.filter((entry) => match(entry.message, entry.name, String(entry.index)))
					.map((entry) => entry.name);
			default:
				return [];
		}
	}

	/** Currently selected row id for a panel, including panel-specific fallbacks. */
	selectedIdFor(panel: PanelId): string | null {
		if (panel === 'files' || panel === 'conflicts') return gitStore.selectedFile;
		if (panel === 'commits') return gitStore.selectedCommit;
		if (panel === 'reflog') return gitStore.selectedReflog;
		return gitStore.selectionFor(panel);
	}

	/** Apply the selection for a board row, routing to the right panel state. */
	async selectRow(panel: PanelId, id: string): Promise<void> {
		if (panel === 'files' && id.startsWith('dir:')) {
			this.toggleDir(id.slice(4));
			return;
		}
		if (panel === 'files' || panel === 'conflicts') await this.selectFile(id, false);
		else if (panel === 'commits') await this.selectCommit(id, false);
		else if (panel === 'reflog') await this.selectReflog(id, false);
		else if (panel === 'tags') {
			gitStore.select('tags', id);
			const tag = this.tags.find((entry) => entry.name === id);
			if (tag) await this.showCommitDiff(tag.commit, false);
		} else if (panel === 'remoteBranches') await this.selectRemoteBranch(id, false);
		else gitStore.select(panel, id);
	}

	async selectRemoteBranch(name: string, focusInput = true): Promise<void> {
		gitStore.select('remoteBranches', name);
		this.diff = [];
		this.commitFiles = [];
		this.commitFileDiffPath = null;
		const request = ++this.diffRequest;
		try {
			const heads = await listCommits({ branch: name, limit: 1 });
			if (request !== this.diffRequest) return;
			const head = heads[0];
			if (head) await this.showCommitDiff(head.id, false);
		} catch (e) {
			if (request !== this.diffRequest) return;
			toasts.error(
				t('domain.git.commitDiffUnavailable'),
				e instanceof Error ? e.message : undefined,
			);
		}
		if (focusInput) this.focusKeyInput();
	}

	/** Activate a board row: select it and, on narrow layouts, open its detail pane. */
	async activateRow(panel: PanelId, id: string): Promise<void> {
		if (panel === 'files' && id.startsWith('dir:')) {
			this.toggleDir(id.slice(4));
			return;
		}
		await this.selectRow(panel, id);
		if (this.narrowLayout && hasDetailView(panel) && this.selectedIdFor(panel) !== null) {
			this.detailPane = true;
			void tick().then(() => this.focusMainControl());
		}
	}

	/** Open the narrow detail pane; leaves the wide two-pane layout untouched. */
	showDetail(): void {
		if (this.narrowLayout) this.detailPane = true;
	}

	/** Leave the narrow detail pane, optionally returning focus to the acted row. */
	hideDetail(focusBoard = false): void {
		this.detailPane = false;
		if (!focusBoard) return;
		const panel = this.panel;
		const id = this.selectedIdFor(panel) ?? undefined;
		void tick().then(() => this.focusBoardRowOrFirst(panel, id));
	}

	/** Move the panel selection by one visible row; returns the row id to focus. */
	async stepSelection(delta: number): Promise<string | null> {
		const ids = this.rowIdsFor(this.panel);
		if (ids.length === 0) return null;
		const current = this.selectedIdFor(this.panel);
		const index = current ? ids.indexOf(current) : -1;
		const next =
			index < 0
				? delta > 0
					? 0
					: ids.length - 1
				: Math.min(ids.length - 1, Math.max(0, index + delta));
		const id = ids[next];
		await this.selectRow(this.panel, id);
		if (this.rangePanel === this.panel) this.updateRangeTo(this.panel, id);
		return id;
	}

	/** Whether range selection is active for a panel (defaults to the current panel). */
	isRangeActive(panel: PanelId = this.panel): boolean {
		return this.rangePanel === panel;
	}

	/** Range-selected row ids for a panel. */
	selectedRangeIds(panel: PanelId = this.panel): string[] {
		return this.rangePanel === panel ? (this.rangeSelections[panel] ?? []) : [];
	}

	isRangeSelected(panel: PanelId, id: string): boolean {
		return this.rangePanel === panel && (this.rangeSelections[panel] ?? []).includes(id);
	}

	/** Toggle range selection mode; enabling seeds the anchor with the current row. */
	toggleRangeMode(panel: PanelId = this.panel): void {
		if (this.rangePanel === panel) {
			this.clearRangeSelection();
			return;
		}
		const anchor = this.selectedIdFor(panel);
		const selections: Record<PanelId, string[]> = {
			status: [],
			files: [],
			conflicts: [],
			worktrees: [],
			submodules: [],
			branches: [],
			remoteBranches: [],
			remotes: [],
			tags: [],
			commits: [],
			reflog: [],
			stash: [],
		};
		if (anchor) selections[panel] = [anchor];
		this.rangeSelections = selections;
		this.rangePanel = panel;
		this.rangeAnchor = anchor;
	}

	clearRangeSelection(): void {
		this.rangePanel = null;
		this.rangeAnchor = null;
		this.rangeSelections = {
			status: [],
			files: [],
			conflicts: [],
			worktrees: [],
			submodules: [],
			branches: [],
			remoteBranches: [],
			remotes: [],
			tags: [],
			commits: [],
			reflog: [],
			stash: [],
		};
	}

	/** Seed range mode from the current row before extending with a shifted move. */
	beginRangeExtension(panel: PanelId = this.panel, fallbackId?: string): void {
		if (this.rangePanel === panel) return;
		const current = this.selectedIdFor(panel);
		this.rangePanel = panel;
		this.rangeAnchor = current ?? fallbackId ?? null;
		const seeded = current ?? fallbackId;
		this.rangeSelections = {
			...this.rangeSelections,
			[panel]: seeded ? [seeded] : [],
		};
	}

	/** Recompute the selected slice between the anchor and target without re-selecting. */
	private updateRangeTo(panel: PanelId, targetId: string): void {
		const ids = this.rowIdsFor(panel);
		const fallbackAnchor = this.selectedIdFor(panel) ?? targetId;
		const anchor =
			this.rangeAnchor && ids.includes(this.rangeAnchor) ? this.rangeAnchor : fallbackAnchor;
		const slice = rangeSlice(ids, anchor, targetId);
		if (slice.length === 0) return;
		if (!this.rangeAnchor) this.rangeAnchor = anchor;
		this.rangeSelections = { ...this.rangeSelections, [panel]: slice };
	}

	async extendRangeTo(panel: PanelId, targetId: string): Promise<void> {
		if (this.rangePanel !== panel) this.beginRangeExtension(panel, targetId);
		await this.selectRow(panel, targetId);
		this.updateRangeTo(panel, targetId);
	}

	/** Row click handler: shifted clicks and range mode extend the selection. */
	async handleRowClick(panel: PanelId, id: string, event: MouseEvent): Promise<void> {
		if (event.shiftKey || this.rangePanel === panel) {
			await this.extendRangeTo(panel, id);
			return;
		}
		await this.activateRow(panel, id);
	}

	private pruneRangeSelection(): void {
		if (!this.rangePanel) return;
		const panel = this.rangePanel;
		const ids = new SvelteSet(this.rowIdsFor(panel));
		const kept = (this.rangeSelections[panel] ?? []).filter((id) => ids.has(id));
		if (kept.length === 0) {
			this.clearRangeSelection();
			return;
		}
		this.rangeSelections = { ...this.rangeSelections, [panel]: kept };
		if (this.rangeAnchor && !ids.has(this.rangeAnchor)) this.rangeAnchor = null;
	}

	/** Cycle the active panel through the canonical order; returns the new panel. */
	cyclePanel(delta: number): PanelId {
		const index = PANEL_ORDER.indexOf(this.panel);
		const next = index < 0 ? 0 : (index + delta + PANEL_ORDER.length) % PANEL_ORDER.length;
		this.panel = PANEL_ORDER[next];
		return PANEL_ORDER[next];
	}

	specFor(action: string): RegistryEntry | undefined {
		return this.registry.find((entry) => entry.id === action);
	}

	setViewMode(mode: MainViewMode): void {
		if (!isViewModeValidForPanel(mode, this.panel)) return;
		if (this.viewMode === mode) return;
		this.viewMode = mode;
		this.pruneLineSelection();
		if (mode === 'staging' && gitStore.selectedFile) {
			void this.refreshStagingForFile(gitStore.selectedFile);
		}
		if (mode === 'diff' && this.panel === 'commits' && gitStore.selectedCommit) {
			void this.showCommitDiff(gitStore.selectedCommit);
		}
		if (mode === 'commitFiles' && gitStore.selectedCommit) {
			void this.selectCommit(gitStore.selectedCommit, false);
		}
		if (mode === 'blame' && gitStore.selectedFile) {
			void this.loadBlame(gitStore.selectedFile);
		}
	}

	/** Drop line selections that no longer resolve against the loaded diffs. */
	private pruneLineSelection(): void {
		if (Object.keys(this.lineSelection).length === 0) return;
		const next: Record<string, Record<string, number[]>> = {};
		for (const [path, byHunk] of Object.entries(this.lineSelection)) {
			const kept: Record<string, number[]> = {};
			for (const [key, rows] of Object.entries(byHunk)) {
				const sep = key.indexOf(':');
				if (sep < 0) continue;
				const side = key.slice(0, sep) as StagingSide;
				if (side !== 'unstaged' && side !== 'staged') continue;
				const hunkIndex = Number(key.slice(sep + 1));
				if (!Number.isInteger(hunkIndex)) continue;
				const files = side === 'staged' ? this.stagedDiff : this.diff;
				const selectable = new SvelteSet<number>();
				for (const file of files) {
					if (file.path !== path) continue;
					const hunks = hunksOfDiffFile(file);
					const hunkRows = hunks[hunkIndex];
					if (!hunkRows) continue;
					for (const v of selectableIndices(hunkRows)) selectable.add(v);
				}
				const filtered = rows.filter((v) => selectable.has(v));
				if (filtered.length > 0) kept[key] = filtered;
			}
			if (Object.keys(kept).length > 0) next[path] = kept;
		}
		this.lineSelection = next;
	}

	/** Load line attribution for the blame view; stale responses are dropped. */
	async loadBlame(path: string): Promise<void> {
		const request = ++this.diffRequest;
		this.blameLoading = true;
		try {
			const lines = await getBlame(path).catch(() => []);
			if (request !== this.diffRequest) return;
			this.blameLines = lines;
		} finally {
			if (request === this.diffRequest) this.blameLoading = false;
		}
	}

	focusFilter(): void {
		const scoped = document.getElementById(`git-filter-${this.panel}`);
		if (scoped) {
			scoped.focus();
			return;
		}
		const generic = Array.from(
			document.querySelectorAll<HTMLInputElement>('input[id^="git-filter"]'),
		);
		const visible = generic.find((element) => element.offsetParent !== null) ?? generic[0];
		visible?.focus();
	}

	focusKeyInput(): void {
		document.getElementById('git-input')?.focus();
	}

	/** Focus the first actionable control in the main view. */
	focusMainControl(): void {
		const preferred =
			document.querySelector<HTMLElement>('#git-main [data-main-focus]:not([disabled])') ??
			document.querySelector<HTMLElement>(
				'#git-main button:not([disabled]), #git-main input:not([disabled])',
			);
		const visible =
			preferred && preferred.offsetParent !== null
				? preferred
				: Array.from(
						document.querySelectorAll<HTMLButtonElement | HTMLInputElement>(
							'#git-main button, #git-main input',
						),
					).find((el) => !el.disabled && el.offsetParent !== null);
		visible?.focus();
	}

	/**
	 * Return keyboard focus to the board after an action: the acted row when
	 * it still exists, otherwise the panel's first row. Background reloads no
	 * longer swap the tree, but the acted row itself may be gone (discard,
	 * commit, stash pop), which drops focus to the body and breaks key chains.
	 */
	focusBoardRowOrFirst(panel: PanelId, id?: string): void {
		const scoped = id
			? document.querySelector<HTMLButtonElement>(
					`#git-board [data-board-panel="${panel}"][data-board-id="${CSS.escape(id)}"]`,
				)
			: null;
		(
			scoped ??
			document.querySelector<HTMLButtonElement>(`#git-board [data-board-panel="${panel}"]`)
		)?.focus();
	}

	async reload(): Promise<void> {
		// Background refreshes keep the rendered content (and keyboard focus)
		// in place; only the very first load swaps in the skeleton. The refetch
		// itself stays full: write outcomes fan out across panels and the action
		// endpoint returns no per-row deltas to reconcile against.
		const background = this.meta !== null;
		if (background) {
			this.refreshing = true;
		} else {
			this.loading = true;
			this.loadError = null;
		}
		try {
			this.meta = await getMeta().catch(() => null);
			if (!this.meta) {
				this.noRepo = true;
				return;
			}
			this.noRepo = false;
			const [f, b, c, rf, s, st, wt, sm, rm, tg] = await Promise.all([
				listFiles().catch(() => []),
				listBranches().catch(() => []),
				listCommits({ limit: 50 }).catch(() => []),
				listReflog().catch(() => []),
				listStash().catch(() => []),
				getStatus().catch(() => null),
				listWorktrees().catch(() => []),
				listSubmodules().catch(() => []),
				listRemotes().catch(() => []),
				listTags().catch(() => []),
			]);
			this.files = f;
			this.branches = b;
			this.commits = c;
			this.commitsOffset = c.length;
			this.commitsHasMore = c.length >= 50;
			this.reflogs = rf;
			this.stash = s;
			this.status = st;
			this.worktrees = wt;
			this.submodules = sm;
			this.remotes = rm;
			this.tags = tg;
			try {
				// The registry is static per backend version; later refreshes
				// reuse the first load instead of refetching every cycle.
				if (this.registry.length === 0) {
					this.registry = await getRegistry();
					const drift = checkDrift(
						this.registry.filter((entry) => entry.available).map((entry) => entry.id),
					);
					this.registryDrift = drift.unknown.length > 0 || drift.missing.length > 0 ? drift : null;
					if (drift.unknown.length > 0) {
						toasts.warning(t('domain.git.bindingsDrifted'), drift.unknown.slice(0, 3).join(', '));
					}
					if (drift.missing.length > 0) {
						toasts.warning(
							t('domain.git.bindingsIncomplete'),
							drift.missing.slice(0, 3).join(', '),
						);
					}
				}
			} catch {
				// Registry drift is advisory only.
			}
			if (gitStore.selectedFile) {
				const path = gitStore.selectedFile;
				if (this.viewMode === 'staging') {
					const [unstaged, staged] = await Promise.all([
						getDiff(path).catch(() => []),
						getStagedDiff(path).catch(() => []),
					]);
					this.diff = unstaged;
					this.stagedDiff = staged;
				} else if (this.panel !== 'commits') {
					this.diff = await getDiff(path).catch(() => []);
					this.stagedDiff = [];
				}
				if (this.viewMode === 'blame') {
					await this.loadBlame(path);
				}
				this.pruneLineSelection();
			}
			if (gitStore.selectedCommit && this.panel !== 'reflog') {
				this.commitFiles = await getCommitFiles(gitStore.selectedCommit).catch(() => []);
				if (this.viewMode === 'diff' && this.panel === 'commits') {
					await this.showCommitDiff(gitStore.selectedCommit, false);
				}
			}
			if (gitStore.selectedReflog && this.panel === 'reflog') {
				this.commitFiles = await getCommitFiles(gitStore.selectedReflog).catch(() => []);
				if (this.viewMode === 'diff') {
					await this.showCommitDiff(gitStore.selectedReflog, false);
				}
			}
			if (this.panel === 'remoteBranches') {
				const remoteBranch = gitStore.selectionFor('remoteBranches');
				if (remoteBranch) await this.selectRemoteBranch(remoteBranch, false);
			}
			this.pruneRangeSelection();
		} catch (e) {
			const message = e instanceof Error ? e.message : 'Git request failed';
			if (background) {
				toasts.error(t('domain.git.refreshFailed'), message);
			} else {
				this.loadError = message;
			}
		} finally {
			this.loading = false;
			this.refreshing = false;
			if (this.liveDirty) {
				this.liveDirty = false;
				void this.reload();
			}
		}
	}

	async selectFile(path: string, focusInput = true): Promise<void> {
		gitStore.select('files', path);
		this.clearSelection();
		this.commitFileDiffPath = null;
		const request = ++this.diffRequest;
		if (this.viewMode === 'blame') {
			await this.loadBlame(path);
			if (focusInput) this.focusKeyInput();
			return;
		}
		if (this.viewMode === 'staging') {
			const [unstaged, staged] = await Promise.all([
				getDiff(path).catch(() => []),
				getStagedDiff(path).catch(() => []),
			]);
			if (request !== this.diffRequest) return;
			this.diff = unstaged;
			this.stagedDiff = staged;
		} else {
			const unstaged = await getDiff(path).catch(() => []);
			if (request !== this.diffRequest) return;
			this.diff = unstaged;
			this.stagedDiff = [];
		}
		if (focusInput) this.focusKeyInput();
	}

	async refreshStagingForFile(path: string): Promise<void> {
		const request = ++this.diffRequest;
		const [unstaged, staged] = await Promise.all([
			getDiff(path).catch(() => []),
			getStagedDiff(path).catch(() => []),
		]);
		if (request !== this.diffRequest) return;
		this.diff = unstaged;
		this.stagedDiff = staged;
		this.pruneLineSelection();
	}

	async stageHunk(path: string, hunkIndex: number): Promise<void> {
		await this.dispatchAction('stage.hunk', { path, hunkIndex: String(hunkIndex) }, undefined);
	}

	async unstageHunk(path: string, hunkIndex: number): Promise<void> {
		await this.dispatchAction('unstage.hunk', { path, hunkIndex: String(hunkIndex) }, undefined);
	}

	async stageLines(path: string, hunkIndex: number, lines: number[]): Promise<void> {
		if (lines.length === 0) {
			toasts.error(t('domain.git.emptySelection'), t('domain.git.selectLinesHint'));
			return;
		}
		await this.dispatchAction(
			'stage.lines',
			{ path, hunkIndex: String(hunkIndex), lines: [...lines].sort((a, b) => a - b).join(',') },
			undefined,
		);
	}

	async unstageLines(path: string, hunkIndex: number, lines: number[]): Promise<void> {
		if (lines.length === 0) {
			toasts.error(t('domain.git.emptySelection'), t('domain.git.selectLinesHint'));
			return;
		}
		await this.dispatchAction(
			'unstage.lines',
			{ path, hunkIndex: String(hunkIndex), lines: [...lines].sort((a, b) => a - b).join(',') },
			undefined,
		);
	}

	async discardHunk(path: string, hunkIndex: number): Promise<void> {
		this.openParamDialog('discard.hunk', ['path', 'hunkIndex']);
		this.dialogValues = { path, hunkIndex: String(hunkIndex) };
		this.dialogConfirm = '';
	}

	async discardLines(path: string, hunkIndex: number, lines: number[]): Promise<void> {
		if (lines.length === 0) {
			toasts.error(t('domain.git.emptySelection'), t('domain.git.selectLinesHint'));
			return;
		}
		this.openParamDialog('discard.lines', ['path', 'hunkIndex', 'lines']);
		this.dialogValues = {
			path,
			hunkIndex: String(hunkIndex),
			lines: [...lines].sort((a, b) => a - b).join(','),
		};
		this.dialogConfirm = '';
	}

	async acceptOurs(path: string): Promise<void> {
		await this.dispatchAction('conflict.accept-ours', { path }, undefined);
		this.clearSelection(path);
	}

	async acceptTheirs(path: string): Promise<void> {
		await this.dispatchAction('conflict.accept-theirs', { path }, undefined);
		this.clearSelection(path);
	}

	async resolveConflictBlock(path: string, block: number, side: 'ours' | 'theirs'): Promise<void> {
		await this.dispatchAction(
			'conflict.resolve-block',
			{ path, block: String(block), side },
			undefined,
		);
		this.clearSelection(path);
	}

	clearSelection(path?: string, side?: StagingSide): void {
		if (!path) {
			this.lineSelection = {};
			return;
		}
		if (!(path in this.lineSelection)) return;
		if (!side) {
			const next = { ...this.lineSelection };
			delete next[path];
			this.lineSelection = next;
			return;
		}
		const prefix = `${side}:`;
		const byHunk = { ...this.lineSelection[path] };
		let changed = false;
		for (const key of Object.keys(byHunk)) {
			if (key.startsWith(prefix)) {
				delete byHunk[key];
				changed = true;
			}
		}
		if (!changed) return;
		const all = { ...this.lineSelection };
		if (Object.keys(byHunk).length === 0) {
			delete all[path];
		} else {
			all[path] = byHunk;
		}
		this.lineSelection = all;
	}

	private sideKey(side: StagingSide, hunkIndex: number): string {
		return `${side}:${hunkIndex}`;
	}

	selectedForHunk(path: string, side: StagingSide, hunkIndex: number): number[] {
		return this.lineSelection[path]?.[this.sideKey(side, hunkIndex)] ?? [];
	}

	isLineSelected(path: string, side: StagingSide, hunkIndex: number, lineIndex: number): boolean {
		return this.selectedForHunk(path, side, hunkIndex).includes(lineIndex);
	}

	toggleLine(path: string, side: StagingSide, hunkIndex: number, lineIndex: number): void {
		const key = this.sideKey(side, hunkIndex);
		const current = this.selectedForHunk(path, side, hunkIndex);
		const next = current.includes(lineIndex)
			? current.filter((v) => v !== lineIndex)
			: [...current, lineIndex].sort((a, b) => a - b);
		const byHunk = { ...(this.lineSelection[path] ?? {}) };
		if (next.length === 0) {
			delete byHunk[key];
		} else {
			byHunk[key] = next;
		}
		const all = { ...this.lineSelection };
		if (Object.keys(byHunk).length === 0) {
			delete all[path];
		} else {
			all[path] = byHunk;
		}
		this.lineSelection = all;
	}

	toggleHunk(path: string, side: StagingSide, hunkIndex: number, selectable: number[]): void {
		const key = this.sideKey(side, hunkIndex);
		const current = this.selectedForHunk(path, side, hunkIndex);
		const allSelected = selectable.length > 0 && selectable.every((v) => current.includes(v));
		const byHunk = { ...(this.lineSelection[path] ?? {}) };
		if (allSelected) {
			delete byHunk[key];
		} else {
			byHunk[key] = [...selectable].sort((a, b) => a - b);
		}
		const all = { ...this.lineSelection };
		if (Object.keys(byHunk).length === 0) {
			delete all[path];
		} else {
			all[path] = byHunk;
		}
		this.lineSelection = all;
	}

	selectRange(
		path: string,
		side: StagingSide,
		hunkIndex: number,
		anchor: number,
		target: number,
		selectable: number[],
	): void {
		const lo = Math.min(anchor, target);
		const hi = Math.max(anchor, target);
		const inRange = selectable.filter((v) => v >= lo && v <= hi);
		if (inRange.length === 0) return;
		const key = this.sideKey(side, hunkIndex);
		const current = new SvelteSet(this.selectedForHunk(path, side, hunkIndex));
		for (const v of inRange) current.add(v);
		const next = [...current].sort((a, b) => a - b);
		const byHunk = { ...(this.lineSelection[path] ?? {}) };
		byHunk[key] = next;
		this.lineSelection = { ...this.lineSelection, [path]: byHunk };
	}

	selectAllForFile(path: string, side?: StagingSide): void {
		const merged = { ...(this.lineSelection[path] ?? {}) };
		const collect = (files: DiffFile[], collectSide: StagingSide) => {
			for (const file of files) {
				if (file.path !== path) continue;
				const hunks = hunksOfDiffFile(file);
				hunks.forEach((rows, hunkIndex) => {
					const selectable = selectableIndices(rows);
					if (selectable.length === 0) return;
					const key = this.sideKey(collectSide, hunkIndex);
					const existing = new SvelteSet([...(merged[key] ?? []), ...selectable]);
					merged[key] = [...existing].sort((a, b) => a - b);
				});
			}
		};
		if (!side || side === 'unstaged') collect(this.diff, 'unstaged');
		if (!side || side === 'staged') collect(this.stagedDiff, 'staged');
		if (Object.keys(merged).length === 0) return;
		this.lineSelection = { ...this.lineSelection, [path]: merged };
	}

	private hunksForAction(
		files: DiffFile[],
		path: string,
		side: StagingSide,
	): Map<number, { selectable: number[]; selected: number[] }> {
		const out = new SvelteMap<number, { selectable: number[]; selected: number[] }>();
		for (const file of files) {
			if (file.path !== path) continue;
			const hunks = hunksOfDiffFile(file);
			hunks.forEach((rows, hunkIndex) => {
				out.set(hunkIndex, {
					selectable: selectableIndices(rows),
					selected: this.selectedForHunk(path, side, hunkIndex),
				});
			});
		}
		return out;
	}

	async stageSelected(path: string): Promise<void> {
		const hunks = this.hunksForAction(this.diff, path, 'unstaged');
		const jobs: Array<Promise<void>> = [];
		for (const [hunkIndex, info] of hunks) {
			const relevant = info.selected.filter((v) => info.selectable.includes(v));
			if (relevant.length === 0) continue;
			if (relevant.length === info.selectable.length) {
				jobs.push(
					this.dispatchAction(
						'stage.hunk',
						{ path, hunkIndex: String(hunkIndex) },
						undefined,
						false,
					),
				);
			} else {
				jobs.push(
					this.dispatchAction(
						'stage.lines',
						{
							path,
							hunkIndex: String(hunkIndex),
							lines: [...relevant].sort((a, b) => a - b).join(','),
						},
						undefined,
						false,
					),
				);
			}
		}
		if (jobs.length === 0) {
			toasts.error(t('domain.git.nothingToStage'), t('domain.git.unstagedViewHint'));
			return;
		}
		await Promise.all(jobs);
		await this.afterBatchAction();
	}

	async unstageSelected(path: string): Promise<void> {
		const hunks = this.hunksForAction(this.stagedDiff, path, 'staged');
		const jobs: Array<Promise<void>> = [];
		for (const [hunkIndex, info] of hunks) {
			const relevant = info.selected.filter((v) => info.selectable.includes(v));
			if (relevant.length === 0) continue;
			if (relevant.length === info.selectable.length) {
				jobs.push(
					this.dispatchAction(
						'unstage.hunk',
						{ path, hunkIndex: String(hunkIndex) },
						undefined,
						false,
					),
				);
			} else {
				jobs.push(
					this.dispatchAction(
						'unstage.lines',
						{
							path,
							hunkIndex: String(hunkIndex),
							lines: [...relevant].sort((a, b) => a - b).join(','),
						},
						undefined,
						false,
					),
				);
			}
		}
		if (jobs.length === 0) {
			toasts.error(t('domain.git.nothingToUnstage'), t('domain.git.stagedViewHint'));
			return;
		}
		await Promise.all(jobs);
		await this.afterBatchAction();
	}

	private async afterBatchAction(): Promise<void> {
		this.clearSelection();
		await this.reload();
	}

	/** Whether a file entry still has worktree content waiting to be staged. */
	private needsStaging(file: { kind: string; unstaged: string }): boolean {
		if (file.kind === 'conflicted') return false;
		return file.unstaged !== '.' && file.unstaged !== ' ' && file.unstaged !== '';
	}

	/** Stage every file under a tree directory that is currently visible. */
	async stageDirectory(dir: string): Promise<void> {
		const prefix = `${dir}/`;
		const byPath = new SvelteMap(this.files.map((file) => [file.path, file]));
		const paths = this.rowIdsFor('files').filter((id) => {
			if (id.startsWith('dir:')) return false;
			if (!id.startsWith(prefix)) return false;
			const file = byPath.get(id);
			return file ? this.needsStaging(file) : true;
		});
		if (paths.length === 0) {
			toasts.error(t('domain.git.emptySelection'));
			return;
		}
		await Promise.all(
			paths.map((path) => this.dispatchAction('stage.path', { path }, undefined, false)),
		);
		await this.afterBatchAction();
	}

	/** Toggle one tree directory between expanded and collapsed. */
	toggleDir(dir: string): void {
		this.collapsedDirs = this.collapsedDirs.includes(dir)
			? this.collapsedDirs.filter((entry) => entry !== dir)
			: [...this.collapsedDirs, dir];
	}

	/** Switch the files panel between a flat list and the directory tree. */
	toggleTree(): void {
		this.treeEnabled = !this.treeEnabled;
	}

	/** Stage every file currently visible under the files filter. */
	async stageVisibleFiles(): Promise<void> {
		const byPath = new SvelteMap(this.files.map((file) => [file.path, file]));
		const paths = this.rowIdsFor('files').filter((id) => {
			if (id.startsWith('dir:')) return false;
			const file = byPath.get(id);
			return file ? this.needsStaging(file) : true;
		});
		if (paths.length === 0) {
			toasts.error(t('domain.git.emptySelection'));
			return;
		}
		const jobs = paths.map((path) => this.dispatchAction('stage.path', { path }, undefined, false));
		await Promise.all(jobs);
		await this.afterBatchAction();
	}

	async selectCommit(id: string, focusInput = true): Promise<void> {
		gitStore.select('commits', id);
		this.diff = [];
		this.commitFileDiffPath = null;
		const request = ++this.diffRequest;
		this.commitFiles = await getCommitFiles(id).catch(() => []);
		if (request !== this.diffRequest) return;
		if (this.viewMode === 'diff') {
			await this.showCommitDiff(id, false);
		}
		if (focusInput) this.focusKeyInput();
	}

	async selectReflog(id: string, focusInput = true): Promise<void> {
		gitStore.select('reflog', id);
		this.diff = [];
		this.commitFileDiffPath = null;
		const request = ++this.diffRequest;
		this.commitFiles = await getCommitFiles(id).catch(() => []);
		if (request !== this.diffRequest) return;
		await this.showCommitDiff(id, false);
		if (focusInput) this.focusKeyInput();
	}

	async showCommitDiff(commit: string, focusInput = false): Promise<void> {
		const request = ++this.diffRequest;
		try {
			const diff = await getDiffRange(`${commit}^`, commit);
			if (request !== this.diffRequest) return;
			this.diff = diff;
			this.commitFileDiffPath = null;
		} catch (e) {
			toasts.error(
				t('domain.git.commitDiffUnavailable'),
				e instanceof Error ? e.message : undefined,
			);
		}
		if (focusInput) this.focusKeyInput();
	}

	async showCommitFileDiff(commit: string, path: string): Promise<void> {
		const request = ++this.diffRequest;
		try {
			const diff = await getDiffRange(`${commit}^`, commit, path);
			if (request !== this.diffRequest) return;
			this.diff = diff;
			this.commitFileDiffPath = path;
		} catch (e) {
			toasts.error(
				t('domain.git.commitDiffUnavailable'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async submitToken(): Promise<void> {
		const result = parseToken(this.token, this.panel);
		if (result.kind === 'help') {
			this.helpOpen = true;
			return;
		}
		if (result.kind === 'command') {
			const command = result.preview ?? '';
			this.token = '';
			this.pendingTerminalCommand = command || null;
			this.terminalOpen = true;
			this.layoutFocus = 'terminal';
			if (command) await copyPlainText(command).catch(() => false);
			toasts.info(
				t('domain.git.terminalOpened'),
				t('domain.git.terminalOpenedDetail', { command }),
			);
			return;
		}
		this.token = '';
		if (result.kind !== 'action' || !result.action) return;
		await this.runActionId(result.action);
	}

	async runActionId(action: string): Promise<void> {
		const spec = this.specFor(action);
		if (spec && !spec.available) {
			toasts.error(t('domain.git.actionUnavailable'), spec.reason ?? action);
			return;
		}
		if (action.startsWith('conflict.') && !this.isSelectedConflicted) {
			toasts.error(t('domain.git.noFileSelected'), t('domain.git.filesPanelHint'));
			return;
		}
		if (CLIENT_ONLY_ACTIONS.has(action)) {
			this.focusFilter();
			return;
		}
		if (action === 'range.toggle') {
			this.toggleRangeMode();
			return;
		}
		if (action === 'rebase.mark-base' && this.panel === 'commits') {
			const commit = gitStore.selectedCommit;
			if (!commit) {
				toasts.error(t('domain.git.noCommitSelected'), t('domain.git.commitsPanelHint'));
				return;
			}
			this.rebaseBase = this.rebaseBase === commit ? null : commit;
			return;
		}
		if (action === 'file.tree' && this.panel === 'files') {
			this.toggleTree();
			return;
		}
		if (action === 'file.blame' && this.panel === 'files') {
			const path = this.paramValue(action, 'path');
			if (!path) {
				toasts.error(t('domain.git.noFileSelected'), t('domain.git.filesPanelHint'));
				return;
			}
			this.setViewMode('blame');
			this.showDetail();
			await this.loadBlame(path);
			return;
		}
		if (action === 'rebase.interactive' && this.panel === 'commits') {
			this.openTodoDialog();
			return;
		}
		if (this.panel === 'commits' && (action === 'commit.cherry-pick' || action === 'commit.revert')) {
			const selected = this.selectedRangeIds('commits');
			if (selected.length > 0) {
				const inView = this.rowIdsFor('commits').filter((id) => selected.includes(id));
				const ordered =
					action === 'commit.cherry-pick' ? [...inView].reverse() : inView;
				if (ordered.length > 0) {
					const batchAction =
						action === 'commit.cherry-pick' ? 'commit.cherry-pick-batch' : 'commit.revert-batch';
					await this.dispatchAction(batchAction, { commits: ordered.join(',') }, undefined);
					this.clearRangeSelection();
					return;
				}
			}
		}
		if (
			HUNK_GUIDED_ACTIONS.has(action) &&
			(this.panel === 'files' || this.panel === 'conflicts') &&
			this.viewMode === 'diff' &&
			gitStore.selectedFile &&
			this.paramValue(action, 'hunkIndex').trim() === ''
		) {
			// Keyboard hunk keys need staging focus or a line selection;
			// without either, point at the staging view instead of an
			// empty param dialog. Second Enter on the file gets there.
			if (action.startsWith('unstage.')) {
				toasts.error(t('domain.git.nothingToUnstage'), t('domain.git.stagedViewHint'));
			} else if (action.startsWith('discard.')) {
				toasts.error(t('domain.git.emptySelection'), t('domain.git.selectLinesHint'));
			} else {
				toasts.error(t('domain.git.nothingToStage'), t('domain.git.unstagedViewHint'));
			}
			return;
		}
		if (spec && (spec.params.length > 0 || CONFIRM_DANGERS.has(spec.danger))) {
			// Lazygit-style single-key path: every param resolves from the
			// current selection, the focused staging row or the line selection,
			// and the action needs no confirmation, so run it directly instead
			// of opening the param dialog. Destructive hunk actions still open
			// the dialog, but with the inferred hunk prefilled.
			if (!CONFIRM_DANGERS.has(spec.danger)) {
				const filled: Record<string, string> = {};
				const allResolved = spec.params.every((key) => {
					const value = this.paramValue(action, key).trim();
					if (!value) return false;
					filled[key] = value;
					return true;
				});
				if (allResolved) {
					await this.dispatchAction(action, filled, undefined);
					return;
				}
			}
			this.openParamDialog(action, spec.params);
			return;
		}
		await this.dispatchAction(action, {}, undefined);
	}

	paramDefault(action: string, key: string): string {
		if (key === 'path') {
			if (this.panel === 'submodules') return gitStore.selectedSubmodule ?? '';
			if (this.panel === 'worktrees') return gitStore.selectedWorktree ?? '';
			return gitStore.selectedFile ?? '';
		}
		if (key === 'index' && this.panel === 'stash') {
			const entry = this.stash.find((s) => s.name === gitStore.selectedStash);
			return entry ? String(entry.index) : '';
		}
		if (key === 'commit') {
			if (this.panel === 'reflog') return gitStore.selectedReflog ?? '';
			return gitStore.selectedCommit ?? '';
		}
		if (this.panel === 'remoteBranches') {
			const selected = gitStore.selectionFor('remoteBranches') ?? '';
			const slash = selected.indexOf('/');
			if (key === 'remote' && slash > 0) return selected.slice(0, slash);
			if (key === 'branch' && slash > 0) return selected.slice(slash + 1);
		}
		if (key === 'branch' && this.panel === 'branches') return gitStore.selectedBranch ?? '';
		if (key === 'from' && this.panel === 'branches') return gitStore.selectedBranch ?? '';
		if (key === 'remote') {
			if (this.panel === 'remotes') return gitStore.selectedRemote ?? '';
			if (this.panel === 'branches') return gitStore.selectedRemote ?? '';
			return gitStore.selectedRemote ?? PARAM_DEFAULTS[action]?.[key] ?? '';
		}
		if (key === 'name' && action !== 'remote.add') return gitStore.selectedRemote ?? '';
		if (key === 'tag') return gitStore.selectedTag ?? '';
		return PARAM_DEFAULTS[action]?.[key] ?? '';
	}

	/** Focused staging row, including hunk buttons carrying path/hunk datasets. */
	private focusedStageContext(): { path?: string; hunk?: string; line?: string } | null {
		const active = document.activeElement as HTMLElement | null;
		if (!active || typeof active.closest !== 'function') return null;
		const row = active.closest('[data-stage-row]') as HTMLElement | null;
		if (row?.dataset?.path !== undefined) {
			return { path: row.dataset.path, hunk: row.dataset.hunk, line: row.dataset.line };
		}
		const actionButton = active.closest('button[data-path][data-hunk]') as HTMLElement | null;
		if (actionButton) {
			return { path: actionButton.dataset.path, hunk: actionButton.dataset.hunk };
		}
		return null;
	}

	/** First hunk with a line selection for a path and side, used for single-key hunk actions. */
	private firstSelectedHunk(
		path: string,
		side: StagingSide,
	): { hunkIndex: string; lines: string } | null {
		const byHunk = this.lineSelection[path];
		if (!byHunk) return null;
		const prefix = `${side}:`;
		const keys = Object.keys(byHunk)
			.filter((key) => key.startsWith(prefix))
			.map((key) => Number(key.slice(prefix.length)))
			.filter((key) => Number.isInteger(key) && (byHunk[`${side}:${key}`]?.length ?? 0) > 0)
			.sort((a, b) => a - b);
		if (keys.length === 0) return null;
		const hunkIndex = keys[0];
		return { hunkIndex: String(hunkIndex), lines: [...byHunk[`${side}:${hunkIndex}`]].join(',') };
	}

	/** Param resolution with staging focus and line selection for hunk actions. */
	paramValue(action: string, key: string): string {
		if (key === 'hunkIndex' || key === 'lines') {
			const path = this.paramDefault(action, 'path');
			if (!path) return '';
			const side: StagingSide = action.startsWith('unstage.') ? 'staged' : 'unstaged';
			const focused = this.focusedStageContext();
			const focusedMatches = focused?.path === undefined || focused.path === path;
			if (key === 'hunkIndex') {
				if (focusedMatches && focused?.hunk !== undefined && focused.hunk !== '') {
					return focused.hunk;
				}
				return this.firstSelectedHunk(path, side)?.hunkIndex ?? '';
			}
			const selected = this.firstSelectedHunk(path, side);
			if (selected) return selected.lines;
			if (focusedMatches && focused?.hunk !== undefined && focused?.line !== undefined) {
				return focused.line;
			}
			return '';
		}
		return this.paramDefault(action, key);
	}

	openParamDialog(action: string, params: string[]): void {
		const values: Record<string, string> = {};
		for (const key of params) {
			values[key] = this.paramValue(action, key);
		}
		this.dialogAction = action;
		this.dialogValues = values;
		this.dialogConfirm = '';
		this.dialogOpen = true;
	}

	/** Todo commands offered per row in the interactive rebase plan editor. */
	todoCommands = ['pick', 'reword', 'edit', 'squash', 'fixup', 'drop'];

	/** Open the interactive rebase plan editor. With a selected commit the plan covers that commit through HEAD and uses its parent as base; otherwise it shows the newest ten commits. Rows run oldest-first to match the `rebase -i` todo order. */
	openTodoDialog(): void {
		const selectedId = gitStore.selectedCommit;
		const selectedIndex = selectedId
			? this.commits.findIndex((commit) => commit.id === selectedId)
			: -1;
		const picked =
			selectedIndex >= 0 ? this.commits.slice(0, selectedIndex + 1) : this.commits.slice(0, 10);
		const oldest = picked[picked.length - 1];
		const base =
			selectedIndex >= 0
				? (this.commits[selectedIndex + 1]?.id ?? oldest?.parents?.[0] ?? 'ROOT')
				: (this.commits[picked.length]?.id ?? oldest?.parents?.[0] ?? 'ROOT');
		const rows = [...picked].reverse().map((commit) => ({
			commit: commit.id,
			subject: commit.subject,
			command: 'pick',
		}));
		this.todoRows = rows;
		this.todoBase = base;
		this.todoMessage = '';
		this.todoOpen = true;
	}

	/** Remove the oldest plan row (shrinks the rebased range from below). Deeper rows use the drop command instead of deletion. */
	removeTodoRow(commit: string): void {
		this.todoRows = this.todoRows.filter((row) => row.commit !== commit);
	}

	/** Reorder one plan row by delta; positive moves toward HEAD (later in the todo file). */
	moveTodoRow(commit: string, delta: number): void {
		const index = this.todoRows.findIndex((row) => row.commit === commit);
		const target = index + delta;
		if (index < 0 || target < 0 || target >= this.todoRows.length) return;
		const next = [...this.todoRows];
		const [row] = next.splice(index, 1);
		next.splice(target, 0, row);
		this.todoRows = next;
	}

	async checkoutCommitFile(commit: string, path: string): Promise<void> {
		this.openParamDialog('commit.file-checkout', ['commit', 'path']);
		this.dialogValues = { commit, path };
		this.dialogConfirm = '';
	}

	async discardCommitFile(commit: string, path: string): Promise<void> {
		this.openParamDialog('commit.file-discard', ['commit', 'path']);
		this.dialogValues = { commit, path };
		this.dialogConfirm = '';
	}

	/** Submit the edited plan: single reword may carry the message. */
	async submitTodo(): Promise<void> {
		const base = this.todoBase.trim();
		if (!base || this.todoRows.length === 0) {
			toasts.error(t('domain.git.emptySelection'));
			return;
		}
		const todo = JSON.stringify(
			this.todoRows.map((row) => ({ command: row.command, commit: row.commit })),
		);
		const rewords = this.todoRows.filter((row) => row.command === 'reword').length;
		const message = rewords === 1 ? this.todoMessage.trim() : '';
		this.todoOpen = false;
		await this.dispatchAction('rebase.interactive', { base, todo, message }, base);
	}

	/** Failure-driven entry to force push: prefilled from the rejected push. */
	openForcePush(params: Record<string, string>): void {
		this.dialogAction = 'push.force';
		this.dialogValues = {
			remote: (params.remote ?? '').trim() || 'origin',
			branch: (params.branch ?? '').trim() || this.paramDefault('push.force', 'branch'),
		};
		this.dialogConfirm = '';
		this.dialogOpen = true;
	}

	async confirmDialog(): Promise<void> {
		const action = this.dialogAction;
		if (!action) return;
		const params: Record<string, string> = {};
		for (const [key, value] of Object.entries(this.dialogValues)) {
			const trimmed = value.trim();
			if (trimmed) params[key] = trimmed;
		}
		if (action === 'branch.rebase' && this.rebaseBase && !params.base) {
			params.base = this.rebaseBase;
		}
		let confirm: string | undefined;
		if (this.dialogNeedsTypedConfirm) {
			if (!this.dialogConfirmMatches) {
				toasts.error(t('domain.git.confirmMismatch'));
				return;
			}
			confirm = this.dialogTarget;
		} else if (this.dialogNeedsConfirm) {
			if (this.dialogTarget === '') {
				toasts.error(t('domain.git.confirmMismatch'));
				return;
			}
			confirm = this.dialogTarget;
		}
		this.dialogAction = null;
		this.dialogOpen = false;
		await this.dispatchAction(action, params, confirm);
	}

	async dispatchAction(
		action: string,
		params: Record<string, string>,
		confirm?: string,
		reload = true,
	): Promise<void> {
		const spec = this.specFor(action);
		if (spec && !spec.available) {
			toasts.error(t('domain.git.actionUnavailable'), spec.reason ?? action);
			return;
		}
		if (spec?.params.includes('path') && !params.path) {
			const selected =
				this.panel === 'submodules'
					? gitStore.selectedSubmodule
					: this.panel === 'worktrees'
						? gitStore.selectedWorktree
						: gitStore.selectedFile;
			if (!selected) {
				toasts.error(t('domain.git.noFileSelected'), t('domain.git.filesPanelHint'));
				return;
			}
			params = { ...params, path: selected };
		}
		gitStore.beginAction(action);
		const progressKey = STREAMED_ACTIONS.has(action) ? this.startProgress(action) : null;
		try {
			const outcome = await runAction(
				action,
				params,
				confirm,
				undefined,
				progressKey ? { progressKey } : undefined,
			);
			if (progressKey) this.finishProgress(progressKey);
			if (action === 'branch.rebase') this.rebaseBase = null;
			this.reportOutcome(action, spec, outcome.message || action, outcome.echo, params);
			if (outcome.directory) {
				this.switchWorkspace(outcome.directory, action);
				if (reload) await this.reload();
				return;
			}
			if (reload) {
				const panel = this.panel;
				const actedId =
					params.path ??
					params.branch ??
					params.commit ??
					params.tag ??
					params.name ??
					params.index ??
					this.selectedIdFor(panel) ??
					undefined;
				// Only take focus back when the action stole it: keyboard flow from
				// the board, or a destroyed control (dialog confirm, removed row).
				// A surviving main-view button keeps its own focus for repeat clicks.
				const active = document.activeElement as HTMLElement | null;
				const takeFocusBack =
					active == null || active === document.body || active.closest?.('#git-board') != null;
				this.clearSelection(params.path);
				await this.reload();
				if (takeFocusBack) this.focusBoardRowOrFirst(panel, actedId);
			}
		} catch (e) {
			if (progressKey) this.finishProgress(progressKey);
			const message = e instanceof Error ? e.message : 'Git action failed';
			this.pushActionLog(action, params, `failed: ${message}`);
			gitStore.endAction(message);
			const offerForcePush = action === 'push' && isNonFastForward(message);
			toasts.push({
				title: t('domain.git.actionFailedTitle'),
				description: message,
				tone: 'danger',
				timeout: 8000,
				action: offerForcePush
					? {
							label: t('domain.git.forcePushLease'),
							run: () => this.openForcePush(params),
						}
					: {
							label: t('domain.git.openTerminal'),
							run: () => {
								this.terminalOpen = true;
								this.layoutFocus = 'terminal';
							},
						},
			});
			return;
		}
		gitStore.endAction();
	}

	/**
	 * Success feedback for a completed write action. History-moving
	 * recoverable actions get an 8-second toast with an Undo entry backed
	 * by the reflog undo stack; undo itself offers Redo in the same window.
	 * Staging moves offer the reverse direction instead of history undo.
	 * Every outcome is also appended to the bounded command log.
	 */
	private reportOutcome(
		action: string,
		spec: RegistryEntry | undefined,
		message: string,
		echo?: string,
		params?: Record<string, string>,
	): void {
		this.pushActionLog(action, params ?? {}, echo ? `${message} - ${echo}` : message);
		if (action === 'undo') {
			toasts.push({
				title: message,
				description: echo,
				tone: 'success',
				timeout: 8000,
				action: {
					label: t('domain.git.actionRedo'),
					run: () => {
						void this.runActionId('redo');
					},
				},
			});
			return;
		}
		if (action === 'redo') {
			toasts.success(message, echo);
			return;
		}
		const reverse = STAGING_REVERSE[action];
		if (reverse && params?.path) {
			const reverseParams = { ...params };
			toasts.push({
				title: message,
				description: echo,
				tone: 'success',
				timeout: 8000,
				action: {
					label: t('domain.git.actionReverse'),
					run: () => {
						void this.dispatchAction(reverse, reverseParams, undefined);
					},
				},
			});
			return;
		}
		if (spec?.danger === 'recoverable' && UNDO_TOAST_ACTIONS.has(action)) {
			toasts.push({
				title: message,
				description: echo,
				tone: 'success',
				timeout: 8000,
				action: {
					label: t('domain.git.actionUndo'),
					run: () => {
						void this.runActionId('undo');
					},
				},
			});
			return;
		}
		toasts.success(message, echo);
	}

	private pushActionLog(action: string, params: Record<string, string>, result: string): void {
		const summary = Object.entries(params ?? {})
			.filter(([, value]) => value !== '')
			.map(([key, value]) => `${key}=${value}`)
			.join(' ');
		this.actionSeq += 1;
		this.actionLog = [...this.actionLog, { seq: this.actionSeq, action, summary, result }].slice(
			-8,
		);
	}

	async toggleTerminal(): Promise<void> {
		this.terminalOpen = !this.terminalOpen;
		this.layoutFocus = this.terminalOpen ? 'terminal' : 'none';
	}

	async loadMoreCommits(): Promise<void> {
		if (this.commitsLoading || !this.commitsHasMore) return;
		this.commitsLoading = true;
		try {
			const more = await listCommits({
				limit: 50,
				offset: this.commitsOffset,
			});
			this.commits = [...this.commits, ...more];
			this.commitsOffset += more.length;
			this.commitsHasMore = more.length >= 50;
		} catch (e) {
			toasts.error(
				t('domain.git.moreCommitsUnavailable'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			this.commitsLoading = false;
		}
	}
}
