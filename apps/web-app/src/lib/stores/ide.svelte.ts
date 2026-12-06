import { untrack } from 'svelte';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { releaseFileModel, retargetFileModel } from '#lib/ide/editor-models';
import { diffKeyFor, type DiffBase, type DiffTarget } from '#lib/ide/diff-tabs';
import { listFs, readFsFile, writeFsFile, languageForPath } from '#lib/services/fs';
import { getMeta, getStatus, listFiles, type RepoMeta, type StatusCounts } from '#lib/services/git';
import { aggregateBadges, badgeForFile, type GitBadgeLevel } from '#lib/utils/git-badges';
import {
	resolveDirDecoration,
	resolveFileDecoration,
	type FileDecoration,
	type ProblemSummary,
} from '#lib/ide/file-decorations';
import { toasts } from '#lib/stores/toast.svelte';
import { t } from '#lib/i18n';
import { directoryNamespace, onDirectoryChange, resolveDirectory } from '#lib/api/workspace';
import type { FsEntry } from '#lib/services/fs';

export interface IdeFileTab {
	path: string;
	content: string;
	original: string;
	hash: string | null;
	language: string;
	loading: boolean;
	saving: boolean;
	error: string | null;
	isBinary: boolean;
	truncated: boolean;
	preview: boolean;
}

export interface IdeDiffTab {
	key: string;
	path: string;
	base: DiffBase;
}

/** A view over the shared document pool. Tabs are referenced by path so the
 * same file open in two panes shares one model, one content and one dirty
 * state, matching the document/pane split of the reference editor. */
export interface IdePane {
	id: number;
	tabPaths: string[];
	activePath: string | null;
	diffKeys: string[];
	activeDiffKey: string | null;
	/** Relative flex weight used to size this pane inside the editor area. */
	size: number;
}

export type IdeSplitAxis = 'x' | 'y';

export interface IdeDirState {
	entries: FsEntry[] | null;
	loading: boolean;
	error: string | null;
	loaded: boolean;
	/** In-flight listing; forced reloads join it instead of dropping themselves. */
	pending: Promise<void> | null;
	/** Bumped by every invalidate; a fetch that spans one is stale. */
	epoch: number;
}

function storageKey(suffix: string): string {
	return `wf.ide.v1.${suffix}`;
}

/** Namespace isolating tab state per workspace directory. Empty in
 * directory-less mode so previous single-workspace keys keep working. */
function workspaceNs(): string {
	try {
		return directoryNamespace(resolveDirectory());
	} catch {
		return '';
	}
}

/** Tab-scoped keys: open files follow the active workspace directory so
 * two tabs pinned to different workspaces never share file state. */
function tabKey(suffix: string): string {
	return `wf.ide.v1${workspaceNs()}.${suffix}`;
}

function readTabSession<T>(suffix: string, fallback: T): T {
	try {
		const raw = sessionStorage.getItem(tabKey(suffix));
		if (!raw) return fallback;
		return JSON.parse(raw) as T;
	} catch {
		return fallback;
	}
}

function writeTabSession(suffix: string, value: unknown): void {
	try {
		sessionStorage.setItem(tabKey(suffix), JSON.stringify(value));
	} catch {
		// Session storage unavailable; tabs stay memory-only.
	}
}

function writeSession(key: string, value: unknown): void {
	try {
		sessionStorage.setItem(storageKey(key), JSON.stringify(value));
	} catch {
		// Session storage unavailable; tabs stay memory-only.
	}
}

const MAX_OPEN_TABS = 20;
const MAX_DIFF_TABS = 10;
const MAX_PANES = 4;

const TERMINAL_HEIGHT_DEFAULT = 192;
const TERMINAL_HEIGHT_MIN = 120;
const TERMINAL_HEIGHT_MAX = 600;
const SIDEBAR_WIDTH_DEFAULT = 256;
const SIDEBAR_WIDTH_MIN = 160;
const SIDEBAR_WIDTH_MAX = 480;
const HISTORY_WIDTH_DEFAULT = 288;
const HISTORY_WIDTH_MIN = 200;
const HISTORY_WIDTH_MAX = 480;
const HISTORY_CHANGES_HEIGHT_DEFAULT = 280;
const HISTORY_CHANGES_HEIGHT_MIN = 120;
const HISTORY_CHANGES_HEIGHT_MAX = 640;

export interface IdeReveal {
	path: string;
	line: number | null;
	col: number | null;
}

/** UI-level IDE commands that can be queued from the command palette. */
export type IdeCommand =
	| 'quickOpen'
	| 'contentSearch'
	| 'newFile'
	| 'newFolder'
	| 'saveFile'
	| 'saveAll'
	| 'reveal'
	| 'copyPath'
	| 'cut'
	| 'copy'
	| 'paste'
	| 'selectAll'
	| 'clearSelection'
	| 'upload'
	| 'download'
	| 'focusSearch'
	| 'toggleHistory'
	| 'nextChange'
	| 'prevChange'
	| 'viewDiff';

/** Session-scoped clipboard: paths plus copy/cut semantics. Never persisted. */
export interface IdeClipboard {
	mode: 'cut' | 'copy';
	paths: string[];
}

export type IdeSidebarView = 'tree' | 'search' | 'outline';

export class IdeStore {
	dirs = $state<SvelteMap<string, IdeDirState>>(new SvelteMap());
	/** Shared document pool. Panes reference these tabs by path. */
	tabs = $state<IdeFileTab[]>([]);
	/** Virtual diff tabs. Never persisted: bases go stale with the repo. */
	diffs = $state<IdeDiffTab[]>([]);
	/** Editor panes. The first pane is always present and holds the primary view. */
	panes = $state<IdePane[]>([
		{ id: 1, tabPaths: [], activePath: null, diffKeys: [], activeDiffKey: null, size: 1 },
	]);
	focusedPaneId = $state(1);
	splitAxis = $state<IdeSplitAxis>('x');
	private nextPaneId = 2;

	/** The pane the user is currently editing. Global file-level actions
	 * (status bar, outline, shortcuts) operate on this pane's selection. */
	focusedPane(): IdePane {
		return this.panes.find((p) => p.id === this.focusedPaneId) ?? this.panes[0]!;
	}

	/** Active file of the focused pane. Kept as a getter so every existing
	 * reader of `ide.activePath` transparently follows pane focus. */
	get activePath(): string | null {
		return this.focusedPane().activePath;
	}
	set activePath(path: string | null) {
		this.focusedPane().activePath = path;
	}

	get activeDiffKey(): string | null {
		return this.focusedPane().activeDiffKey;
	}
	set activeDiffKey(key: string | null) {
		this.focusedPane().activeDiffKey = key;
	}

	/** Focus a pane. File-level actions follow the focused pane. */
	focusPane(id: number): void {
		if (this.panes.some((p) => p.id === id)) this.focusedPaneId = id;
	}

	/** Split the focused pane along `axis`, opening a copy of its active file
	 * in the new pane. The document model is shared, so edits stay in sync. */
	splitPane(axis: IdeSplitAxis = this.splitAxis): void {
		if (this.panes.length >= MAX_PANES) return;
		const source = this.focusedPane();
		const id = this.nextPaneId;
		this.nextPaneId += 1;
		const pane: IdePane = {
			id,
			tabPaths: source.activePath ? [source.activePath] : [],
			activePath: source.activePath,
			diffKeys: source.activeDiffKey ? [source.activeDiffKey] : [],
			activeDiffKey: source.activeDiffKey,
			size: 1,
		};
		source.size = Math.max(0.5, source.size / 2);
		const index = this.panes.findIndex((p) => p.id === source.id);
		this.panes = [...this.panes.slice(0, index + 1), pane, ...this.panes.slice(index + 1)];
		this.focusedPaneId = id;
		this.splitAxis = axis;
	}

	/** Close a pane and move focus to a neighbour. The last pane cannot close. */
	closePane(id: number): void {
		if (this.panes.length <= 1) return;
		const index = this.panes.findIndex((p) => p.id === id);
		if (index < 0) return;
		const next = this.panes.filter((p) => p.id !== id);
		this.panes = next;
		if (this.focusedPaneId === id) {
			const neighbour = next[Math.min(index, next.length - 1)] ?? next[0]!;
			this.focusedPaneId = neighbour.id;
		}
	}

	/** Close every tab of a pane without touching documents open elsewhere. */
	closePaneTabs(): void {
		const pane = this.focusedPane();
		const paths = new SvelteSet(pane.tabPaths);
		for (const path of paths) this.forceClose(path);
	}

	/** Adjust the weight of a pane against its previous sibling by `delta`.
	 * Positive delta grows the pane; both weights stay within a sane range. */
	resizePane(id: number, delta: number): void {
		const index = this.panes.findIndex((p) => p.id === id);
		if (index <= 0) return;
		const pane = this.panes[index]!;
		const sibling = this.panes[index - 1]!;
		const total = pane.size + sibling.size;
		const next = Math.min(total - 0.25, Math.max(0.25, pane.size + delta));
		pane.size = next;
		sibling.size = total - next;
	}

	/** Evenly redistribute all pane weights. */
	resetPaneSizes(): void {
		for (const pane of this.panes) pane.size = 1;
	}

	/** Add a file tab to a pane and make it that pane's active file. */
	setPaneActive(paneId: number, path: string): void {
		const pane = this.panes.find((p) => p.id === paneId);
		if (!pane || !this.tabs.some((t) => t.path === path)) return;
		if (!pane.tabPaths.includes(path)) pane.tabPaths.push(path);
		pane.activePath = path;
		pane.activeDiffKey = null;
	}

	/** Add a diff tab to a pane and focus it there. */
	setPaneActiveDiff(paneId: number, key: string): void {
		const pane = this.panes.find((p) => p.id === paneId);
		if (!pane || !this.diffs.some((d) => d.key === key)) return;
		if (!pane.diffKeys.includes(key)) pane.diffKeys.push(key);
		pane.activeDiffKey = key;
		pane.activePath = null;
	}

	/** Drop paths from every pane, repairing any active pointer that referenced them. */
	private dropPathsFromPanes(removed: ReadonlySet<string>): void {
		for (const pane of this.panes) {
			pane.tabPaths = pane.tabPaths.filter((p) => !removed.has(p));
			if (pane.activePath && removed.has(pane.activePath)) {
				pane.activePath = pane.tabPaths[0] ?? null;
			}
		}
	}

	/** Drop diff keys from every pane, repairing active pointers. */
	private dropDiffsFromPanes(removed: ReadonlySet<string>): void {
		for (const pane of this.panes) {
			pane.diffKeys = pane.diffKeys.filter((k) => !removed.has(k));
			if (pane.activeDiffKey && removed.has(pane.activeDiffKey)) {
				pane.activeDiffKey = pane.diffKeys[0] ?? null;
			}
		}
	}

	/** Rewrite pane references in place after a rename. */
	private retargetPanes(pairs: Array<{ from: string; to: string }>): void {
		if (pairs.length === 0) return;
		const map: Record<string, string> = Object.create(null);
		for (const pair of pairs) map[pair.from] = pair.to;
		for (const pane of this.panes) {
			pane.tabPaths = pane.tabPaths.map((p) => map[p] ?? p);
			if (pane.activePath) pane.activePath = map[pane.activePath] ?? pane.activePath;
		}
	}

	/** Rewrite diff-key references in place after a rename. */
	private retargetDiffPanes(pairs: Array<{ from: string; to: string }>): void {
		if (pairs.length === 0) return;
		const map: Record<string, string> = Object.create(null);
		for (const pair of pairs) map[pair.from] = pair.to;
		for (const pane of this.panes) {
			pane.diffKeys = pane.diffKeys.map((k) => map[k] ?? k);
			if (pane.activeDiffKey) {
				pane.activeDiffKey = map[pane.activeDiffKey] ?? pane.activeDiffKey;
			}
		}
	}
	root = $state<string>('');
	terminalOpen = $state(false);
	terminalHeight = $state(TERMINAL_HEIGHT_DEFAULT);
	terminalMaximized = $state(false);
	sidebarOpen = $state(true);
	sidebarWidth = $state(SIDEBAR_WIDTH_DEFAULT);
	historyWidth = $state(HISTORY_WIDTH_DEFAULT);
	historyChangesHeight = $state(HISTORY_CHANGES_HEIGHT_DEFAULT);
	pendingReveal = $state<IdeReveal | null>(null);
	gitBadges = $state<SvelteMap<string, GitBadgeLevel>>(new SvelteMap());
	gitBadgesAvailable = $state(true);
	problems = $state<SvelteMap<string, ProblemSummary>>(new SvelteMap());
	revealRequest = $state<string | null>(null);
	commandQueue = $state<IdeCommand[]>([]);
	rootCreateRequest = $state<{ isDir: boolean; nonce: number } | null>(null);
	uploadRequest = $state<{ dir: string; nonce: number } | null>(null);
	clipboard = $state<IdeClipboard | null>(null);
	selectedPaths = $state<string[]>([]);
	anchorPath = $state<string | null>(null);
	sidebarView = $state<IdeSidebarView>('tree');
	searchTab = $state<'files' | 'content'>('files');
	historyOpen = $state(false);
	/** Centered quick-open overlay, toggled by Mod+P. */
	quickOpenOpen = $state(false);
	/** Most recently closed file tabs, newest last; bounded for session use. */
	recentlyClosed = $state<string[]>([]);
	gitMeta = $state<RepoMeta | null>(null);
	gitCounts = $state<StatusCounts | null>(null);
	/** Bumped after saves and git writes so gutter and history refresh. */
	gitRefreshSeq = $state(0);

	constructor() {
		this.restoreTabs();
		// A directory switch drops workspace-bound state and reloads it for
		// the new directory; layout chrome (sizes, panel flags) stays global.
		if (typeof window !== 'undefined') {
			onDirectoryChange(() => this.resetForDirectory());
		}
		if (typeof sessionStorage !== 'undefined') {
			const terminal = sessionStorage.getItem(storageKey('terminal'));
			this.terminalOpen = terminal === '1';
			const height = Number(
				sessionStorage.getItem(storageKey('term-height')) ?? String(TERMINAL_HEIGHT_DEFAULT),
			);
			if (
				Number.isFinite(height) &&
				height >= TERMINAL_HEIGHT_MIN &&
				height <= TERMINAL_HEIGHT_MAX
			) {
				this.terminalHeight = height;
			}
			this.terminalMaximized = sessionStorage.getItem(storageKey('term-max')) === '1';
			const sidebar = sessionStorage.getItem(storageKey('sidebar'));
			this.sidebarOpen = sidebar === null ? true : sidebar === '1';
			const sidebarWidth = Number(
				sessionStorage.getItem(storageKey('sidebar-width')) ?? String(SIDEBAR_WIDTH_DEFAULT),
			);
			if (
				Number.isFinite(sidebarWidth) &&
				sidebarWidth >= SIDEBAR_WIDTH_MIN &&
				sidebarWidth <= SIDEBAR_WIDTH_MAX
			) {
				this.sidebarWidth = sidebarWidth;
			}
			const historyWidth = Number(
				sessionStorage.getItem(storageKey('history-width')) ?? String(HISTORY_WIDTH_DEFAULT),
			);
			if (
				Number.isFinite(historyWidth) &&
				historyWidth >= HISTORY_WIDTH_MIN &&
				historyWidth <= HISTORY_WIDTH_MAX
			) {
				this.historyWidth = historyWidth;
			}
			const historyChangesHeight = Number(
				sessionStorage.getItem(storageKey('history-changes-height')) ??
					String(HISTORY_CHANGES_HEIGHT_DEFAULT),
			);
			if (
				Number.isFinite(historyChangesHeight) &&
				historyChangesHeight >= HISTORY_CHANGES_HEIGHT_MIN &&
				historyChangesHeight <= HISTORY_CHANGES_HEIGHT_MAX
			) {
				this.historyChangesHeight = historyChangesHeight;
			}
			this.historyOpen = sessionStorage.getItem(storageKey('history')) === '1';
		}
		this.restoreDrafts();
	}

	/** Drop workspace-bound state and reload it for the current directory. */
	resetForDirectory(): void {
		for (const tab of this.tabs) releaseFileModel(tab.path);
		this.dirs = new SvelteMap();
		this.tabs = [];
		this.diffs = [];
		this.panes = [
			{ id: 1, tabPaths: [], activePath: null, diffKeys: [], activeDiffKey: null, size: 1 },
		];
		this.focusedPaneId = 1;
		this.nextPaneId = 2;
		this.pendingReveal = null;
		this.gitBadges = new SvelteMap();
		this.problems = new SvelteMap();
		this.revealRequest = null;
		this.commandQueue = [];
		this.clipboard = null;
		this.selectedPaths = [];
		this.anchorPath = null;
		this.root = '';
		this.restoreTabs();
		this.restoreDrafts();
	}

	private restoreTabs(): void {
		const saved = readTabSession<{ tabs: string[]; active: string | null }>('tabs', {
			tabs: [],
			active: null,
		});
		// Session storage is untrusted: validate the shape and drop duplicate
		// paths so a keyed each block can never throw each_key_duplicate.
		const savedPaths = Array.isArray(saved?.tabs) ? saved.tabs : [];
		const seenPaths = new SvelteSet<string>();
		const restoredPaths: string[] = [];
		for (const candidate of savedPaths) {
			if (typeof candidate !== 'string' || candidate === '' || seenPaths.has(candidate)) {
				continue;
			}
			seenPaths.add(candidate);
			restoredPaths.push(candidate);
			if (restoredPaths.length >= MAX_OPEN_TABS) break;
		}
		if (restoredPaths.length > 0) {
			this.tabs = restoredPaths.map((path) => ({
				path,
				content: '',
				original: '',
				hash: null,
				language: languageForPath(path),
				loading: true,
				saving: false,
				error: null,
				isBinary: false,
				truncated: false,
				preview: false,
			}));
			const savedActive = typeof saved?.active === 'string' ? saved.active : null;
			const active =
				savedActive && seenPaths.has(savedActive) ? savedActive : (restoredPaths[0] ?? null);
			const primary = this.focusedPane();
			primary.tabPaths = [...restoredPaths];
			primary.activePath = active;
		}
	}

	private persistTabs(): void {
		writeTabSession('tabs', {
			tabs: this.tabs.map((t) => t.path),
			active: this.activePath,
		});
	}

	setRoot(root: string): void {
		this.root = root;
	}

	dirState(path: string): IdeDirState {
		const hit = this.dirs.get(path);
		if (hit) return hit;
		// First-seen dirs are created here too: the write runs untracked so
		// template and derived callers never throw state_unsafe_mutation.
		return untrack(() => {
			let state = this.dirs.get(path);
			if (!state) {
				state = {
					entries: null,
					loading: false,
					error: null,
					loaded: false,
					pending: null,
					epoch: 0,
				};
				this.dirs.set(path, state);
			}
			return state;
		});
	}

	/**
	 * Publish a snapshot so template readers see the new rows. Map values
	 * are not deeply reactive: mutating the stored object in place never
	 * notifies, so every user-visible transition replaces the entry. A
	 * same-reference set would be a no-op, hence the snapshot copy.
	 */
	private publishDir(path: string, state: IdeDirState): IdeDirState {
		const snapshot: IdeDirState = { ...state };
		this.dirs.set(path, snapshot);
		return snapshot;
	}

	async loadDir(path: string, force = false): Promise<void> {
		let state = this.dirState(path);
		if (state.loading) {
			// A forced reload joins the in-flight fetch instead of dropping
			// itself: structural mutations must never lose their tree refresh.
			if (!force || !state.pending) return;
			try {
				await state.pending;
			} catch {
				// A failed stale fetch must not block the fresh load below.
			}
			state = this.dirState(path);
			if (state.loaded && !force) return;
		} else if (state.loaded && !force) {
			return;
		}
		// Loop: an invalidate that lands while fetching voids the rows just
		// read, so re-read instead of publishing a stale tree.
		for (;;) {
			state = this.dirState(path);
			const seen = state.epoch;
			state.loading = true;
			state.error = null;
			state = this.publishDir(path, state);
			let entries: FsEntry[] | null = null;
			let failure: unknown = null;
			const pending = listFs(path).then(
				(rows) => {
					entries = rows;
				},
				(e) => {
					failure = e;
				},
			);
			state.pending = pending;
			await pending;
			state = this.dirState(path);
			if (state.pending === pending) {
				state.pending = null;
				state.loading = false;
			}
			if (state.epoch !== seen) continue;
			if (failure !== null) {
				state.error = failure instanceof Error ? failure.message : String(failure);
			} else if (entries !== null) {
				state.entries = entries;
				state.loaded = true;
			}
			this.publishDir(path, state);
			return;
		}
	}

	/**
	 * Targeted invalidate of one directory listing. Ancestors never render
	 * the changed entries (a listing shows direct children only), so only
	 * the direct parent is invalidated; its forced reload publishes the
	 * visible transition. Stays silent on purpose: the reload that always
	 * follows renders the rows without flashing an empty tree.
	 */
	invalidateDir(path: string): void {
		const state = this.dirs.get(path);
		if (state) {
			state.loaded = false;
			state.entries = null;
			// In-flight fetches that span this invalidate re-read on completion
			// instead of publishing rows from before the mutation.
			state.epoch += 1;
		}
	}

	active(): IdeFileTab | null {
		if (!this.activePath) return this.tabs[0] ?? null;
		return this.tabs.find((t) => t.path === this.activePath) ?? null;
	}

	isDirty(path: string): boolean {
		const tab = this.tabs.find((t) => t.path === path);
		return tab ? tab.content !== tab.original : false;
	}

	get dirtyPaths(): string[] {
		return this.tabs.filter((t) => t.content !== t.original).map((t) => t.path);
	}

	/** Open one diff tab per file per base. Repeat opens focus the tab. */
	openDiff(target: DiffTarget): void {
		const key = diffKeyFor(target);
		const hit = this.diffs.find((d) => d.key === key);
		if (hit) {
			this.setPaneActiveDiff(this.focusedPaneId, key);
			return;
		}
		this.diffs.push({ key, path: target.path, base: { ...target.base } });
		while (this.diffs.length > MAX_DIFF_TABS) {
			const victim = this.diffs.find((d) => d.key !== key);
			if (!victim) break;
			this.diffs = this.diffs.filter((d) => d !== victim);
			this.dropDiffsFromPanes(new SvelteSet([victim.key]));
		}
		this.setPaneActiveDiff(this.focusedPaneId, key);
	}

	closeDiff(key: string): void {
		this.diffs = this.diffs.filter((d) => d.key !== key);
		this.dropDiffsFromPanes(new SvelteSet([key]));
	}

	activeDiff(): IdeDiffTab | null {
		if (!this.activeDiffKey) return null;
		return this.diffs.find((d) => d.key === this.activeDiffKey) ?? null;
	}

	/** File path the visible diff tab compares, if any. */
	diffTargetPath(): string | null {
		return this.activeDiff()?.path ?? null;
	}

	private dropDiffsForPath(path: string): void {
		const prefix = `${path}/`;
		const doomed = this.diffs.filter((d) => d.path === path || d.path.startsWith(prefix));
		if (doomed.length === 0) return;
		const keys = new SvelteSet(doomed.map((d) => d.key));
		this.diffs = this.diffs.filter((d) => !keys.has(d.key));
		this.dropDiffsFromPanes(keys);
	}

	async openFile(
		path: string,
		preview = false,
		line?: number | null,
		col?: number | null,
	): Promise<void> {
		const lineNo = line !== undefined && line !== null && line >= 1 ? Math.floor(line) : null;
		const colNo = col !== undefined && col !== null && col >= 1 ? Math.floor(col) : null;
		if (lineNo !== null || colNo !== null) {
			this.pendingReveal = { path, line: lineNo, col: colNo };
		} else if (this.pendingReveal?.path === path) {
			this.pendingReveal = null;
		}
		const existing = this.tabs.find((t) => t.path === path);
		if (existing) {
			this.setPaneActive(this.focusedPaneId, path);
			if (!preview) existing.preview = false;
			if (existing.loading) await this.loadFile(path);
			this.persistTabs();
			return;
		}
		const tab: IdeFileTab = {
			path,
			content: '',
			original: '',
			hash: null,
			language: languageForPath(path),
			loading: true,
			saving: false,
			error: null,
			isBinary: false,
			truncated: false,
			preview,
		};
		if (preview) {
			const previewIndex = this.tabs.findIndex((t) => t.preview);
			if (previewIndex >= 0) {
				const [replaced] = this.tabs.splice(previewIndex, 1, tab);
				if (replaced && replaced.path !== tab.path) {
					releaseFileModel(replaced.path);
					this.dropPathsFromPanes(new SvelteSet([replaced.path]));
				}
			} else this.tabs.push(tab);
		} else {
			this.tabs.push(tab);
		}
		this.evictExcessTabs(path);
		this.setPaneActive(this.focusedPaneId, path);
		this.persistTabs();
		await this.loadFile(path);
	}

	/** Ensure a file tab exists without focusing it. The editable diff
	 * side reuses the file model, so unstaged diffs need the tab loaded
	 * even when the user never opened the file. */
	async ensureFileTab(path: string): Promise<void> {
		const existing = this.tabs.find((t) => t.path === path);
		if (existing) {
			if (existing.loading) await this.loadFile(path);
			return;
		}
		const tab: IdeFileTab = {
			path,
			content: '',
			original: '',
			hash: null,
			language: languageForPath(path),
			loading: true,
			saving: false,
			error: null,
			isBinary: false,
			truncated: false,
			preview: true,
		};
		this.tabs.push(tab);
		this.evictExcessTabs(path);
		this.persistTabs();
		await this.loadFile(path);
	}

	private evictExcessTabs(keepPath: string): void {
		let evicted = 0;
		while (this.tabs.length > MAX_OPEN_TABS) {
			const victim = this.tabs.find(
				(t) => t.path !== keepPath && t.path !== this.activePath && t.content === t.original,
			);
			if (!victim) return;
			this.tabs = this.tabs.filter((t) => t !== victim);
			this.dropPathsFromPanes(new SvelteSet([victim.path]));
			releaseFileModel(victim.path);
			this.problems.delete(victim.path);
			evicted += 1;
		}
		if (evicted > 0) {
			toasts.warning(t('page.ide.tabLimitTitle', { count: evicted }));
		}
	}

	async loadFile(path: string, silent = false): Promise<void> {
		const tab = this.tabs.find((t) => t.path === path);
		if (!tab) return;
		const background = silent && tab.content !== '';
		if (!background) {
			tab.loading = true;
		}
		tab.error = null;
		try {
			const file = await readFsFile(path);
			tab.isBinary = file.is_binary;
			tab.truncated = file.truncated ?? false;
			tab.hash = file.hash ?? null;
			const serverContent = file.is_binary ? '' : (file.content ?? '');
			const drafts = this.readDrafts();
			const draft = drafts[path];
			if (
				!tab.truncated &&
				!tab.isBinary &&
				draft &&
				typeof draft.content === 'string' &&
				draft.content !== serverContent
			) {
				tab.original = serverContent;
				tab.content = draft.content;
			} else {
				tab.content = serverContent;
				tab.original = tab.content;
				this.clearDraft(path);
			}
		} catch (e) {
			tab.error = e instanceof Error ? e.message : String(e);
		} finally {
			tab.loading = false;
		}
	}

	updateContent(path: string, content: string): void {
		const tab = this.tabs.find((t) => t.path === path);
		if (tab) {
			tab.content = content;
			this.persistDraft(path, content, tab.original);
		}
	}

	/**
	 * Reflect a write performed outside the editor (e.g. search replace) onto
	 * an open tab. Clean tabs adopt the new disk content directly; dirty tabs
	 * are left untouched so a local draft is never silently discarded. Returns
	 * false when the tab is dirty or absent, letting the caller warn the user.
	 */
	applyExternalWrite(path: string, content: string, hash: string): boolean {
		const tab = this.tabs.find((t) => t.path === path);
		if (!tab || tab.content !== tab.original) return false;
		tab.content = content;
		tab.original = content;
		tab.hash = hash || null;
		this.clearDraft(path);
		return true;
	}

	moveTab(from: string, to: string): void {
		if (from === to) return;
		const entries = [...this.tabs];
		const fromIndex = entries.findIndex((t) => t.path === from);
		const toIndex = entries.findIndex((t) => t.path === to);
		if (fromIndex < 0 || toIndex < 0) return;
		const [moved] = entries.splice(fromIndex, 1);
		if (!moved) return;
		const target = fromIndex < toIndex ? toIndex - 1 : toIndex;
		entries.splice(target, 0, moved);
		this.tabs = entries;
		const pane = this.focusedPane();
		const paneFrom = pane.tabPaths.indexOf(from);
		const paneTo = pane.tabPaths.indexOf(to);
		if (paneFrom >= 0 && paneTo >= 0) {
			const order = [...pane.tabPaths];
			const [movedPath] = order.splice(paneFrom, 1);
			if (movedPath) order.splice(paneFrom < paneTo ? paneTo - 1 : paneTo, 0, movedPath);
			pane.tabPaths = order;
		}
		this.persistTabs();
	}

	private draftKey(): string {
		return `wf.ide.drafts.v1${workspaceNs()}`;
	}

	private readDrafts(): Record<string, { content: string; savedAt: number }> {
		try {
			const raw = localStorage.getItem(this.draftKey());
			if (!raw) return {};
			const parsed = JSON.parse(raw) as Record<string, { content: string; savedAt: number }>;
			if (typeof parsed !== 'object' || parsed === null) return {};
			return parsed;
		} catch {
			return {};
		}
	}

	private persistDraft(path: string, content: string, original: string): void {
		try {
			if (typeof localStorage === 'undefined') return;
			const drafts = this.readDrafts();
			if (content === original) {
				if (path in drafts) {
					delete drafts[path];
					localStorage.setItem(this.draftKey(), JSON.stringify(drafts));
				}
				return;
			}
			if (content.length > 512 * 1024) return;
			drafts[path] = { content, savedAt: Date.now() };
			const keys = Object.keys(drafts);
			if (keys.length > 30) {
				const oldest = keys
					.map((key) => ({ key, at: drafts[key]?.savedAt ?? 0 }))
					.sort((a, b) => a.at - b.at)[0];
				if (oldest) delete drafts[oldest.key];
			}
			localStorage.setItem(this.draftKey(), JSON.stringify(drafts));
		} catch {
			// Draft persistence is best-effort.
		}
	}

	private restoreDrafts(): void {
		try {
			if (typeof localStorage === 'undefined') return;
			const drafts = this.readDrafts();
			for (const tab of this.tabs) {
				const draft = drafts[tab.path];
				if (draft && typeof draft.content === 'string') {
					tab.content = draft.content;
					tab.original = '';
				}
			}
		} catch {
			// Corrupt drafts never block startup.
		}
	}

	private clearDraft(path: string): void {
		try {
			if (typeof localStorage === 'undefined') return;
			const drafts = this.readDrafts();
			if (path in drafts) {
				delete drafts[path];
				localStorage.setItem(this.draftKey(), JSON.stringify(drafts));
			}
		} catch {
			// Ignore storage failures.
		}
	}

	async saveFile(path: string, force = false): Promise<boolean> {
		const tab = this.tabs.find((t) => t.path === path);
		if (!tab || tab.saving || tab.isBinary || tab.truncated) return false;
		tab.saving = true;
		tab.error = null;
		try {
			const saved = await writeFsFile(
				path,
				tab.content,
				force ? undefined : (tab.hash ?? undefined),
			);
			tab.original = tab.content;
			tab.hash = saved.hash ?? tab.hash;
			this.clearDraft(path);
			return true;
		} catch (e) {
			tab.error = e instanceof Error ? e.message : String(e);
			return false;
		} finally {
			tab.saving = false;
		}
	}

	async saveAll(): Promise<void> {
		for (const tab of this.tabs) {
			if (tab.content !== tab.original && !tab.isBinary) {
				await this.saveFile(tab.path);
			}
		}
	}

	private rememberClosed(path: string): void {
		this.recentlyClosed = [...this.recentlyClosed.filter((item) => item !== path), path].slice(-10);
	}

	closeFile(path: string): boolean {
		const tab = this.tabs.find((t) => t.path === path);
		if (!tab) return true;
		if (tab.content !== tab.original) return false;
		this.tabs = this.tabs.filter((t) => t.path !== path);
		this.dropPathsFromPanes(new SvelteSet([path]));
		this.rememberClosed(path);
		releaseFileModel(path);
		this.problems.delete(path);
		this.persistTabs();
		return true;
	}

	forceClose(path: string): void {
		const existed = this.tabs.some((t) => t.path === path);
		this.tabs = this.tabs.filter((t) => t.path !== path);
		this.dropPathsFromPanes(new SvelteSet([path]));
		if (existed) this.rememberClosed(path);
		this.dropDiffsForPath(path);
		releaseFileModel(path);
		this.problems.delete(path);
		this.clearDraft(path);
		this.persistTabs();
	}

	/** Close every clean tab except `path`; dirty tabs stay open. */
	closeOtherTabs(path: string): { closed: number; kept: number } {
		const targets = this.tabs.filter((t) => t.path !== path && t.content === t.original);
		for (const tab of targets) this.forceClose(tab.path);
		this.setPaneActive(this.focusedPaneId, path);
		this.persistTabs();
		return {
			closed: targets.length,
			kept: this.tabs.filter((t) => t.path !== path).length,
		};
	}

	/** Close every clean tab; dirty tabs stay open. */
	closeAllTabs(): { closed: number; kept: number } {
		const targets = this.tabs.filter((t) => t.content === t.original);
		for (const tab of targets) this.forceClose(tab.path);
		return { closed: targets.length, kept: this.tabs.length };
	}

	/** Restore the most recently closed tab and focus it. */
	reopenClosed(): string | null {
		for (let index = this.recentlyClosed.length - 1; index >= 0; index -= 1) {
			const path = this.recentlyClosed[index];
			if (!path) continue;
			this.recentlyClosed = this.recentlyClosed.filter((item) => item !== path);
			if (this.tabs.some((t) => t.path === path)) {
				this.setPaneActive(this.focusedPaneId, path);
				this.persistTabs();
				return path;
			}
			void this.openFile(path, false);
			return path;
		}
		return null;
	}

	setTerminalOpen(open: boolean): void {
		this.terminalOpen = open;
		try {
			sessionStorage.setItem(storageKey('terminal'), open ? '1' : '0');
		} catch {
			// Ignore storage failures.
		}
	}

	setTerminalHeight(height: number): void {
		const clamped = Math.min(
			TERMINAL_HEIGHT_MAX,
			Math.max(TERMINAL_HEIGHT_MIN, Math.round(height)),
		);
		this.terminalHeight = clamped;
		try {
			sessionStorage.setItem(storageKey('term-height'), String(clamped));
		} catch {
			// Ignore storage failures.
		}
	}

	setSidebarOpen(open: boolean): void {
		this.sidebarOpen = open;
		writeSession('sidebar', open ? '1' : '0');
	}

	setSidebarWidth(width: number): void {
		const clamped = Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, Math.round(width)));
		this.sidebarWidth = clamped;
		try {
			sessionStorage.setItem(storageKey('sidebar-width'), String(clamped));
		} catch {
			// Ignore storage failures.
		}
	}

	resetSidebarWidth(): void {
		this.setSidebarWidth(SIDEBAR_WIDTH_DEFAULT);
	}

	setHistoryWidth(width: number): void {
		const clamped = Math.min(HISTORY_WIDTH_MAX, Math.max(HISTORY_WIDTH_MIN, Math.round(width)));
		this.historyWidth = clamped;
		try {
			sessionStorage.setItem(storageKey('history-width'), String(clamped));
		} catch {
			// Ignore storage failures.
		}
	}

	resetHistoryWidth(): void {
		this.setHistoryWidth(HISTORY_WIDTH_DEFAULT);
	}

	setHistoryChangesHeight(height: number): void {
		const clamped = Math.min(
			HISTORY_CHANGES_HEIGHT_MAX,
			Math.max(HISTORY_CHANGES_HEIGHT_MIN, Math.round(height)),
		);
		this.historyChangesHeight = clamped;
		try {
			sessionStorage.setItem(storageKey('history-changes-height'), String(clamped));
		} catch {
			// Ignore storage failures.
		}
	}

	resetHistoryChangesHeight(): void {
		this.setHistoryChangesHeight(HISTORY_CHANGES_HEIGHT_DEFAULT);
	}

	resetTerminalHeight(): void {
		this.setTerminalHeight(TERMINAL_HEIGHT_DEFAULT);
	}

	setHistoryOpen(open: boolean): void {
		this.historyOpen = open;
		writeSession('history', open ? '1' : '0');
	}

	setClipboard(next: IdeClipboard | null): void {
		this.clipboard = next ? { mode: next.mode, paths: [...next.paths] } : null;
	}

	clearClipboard(): void {
		this.clipboard = null;
	}

	setSelection(paths: string[]): void {
		this.selectedPaths = [...paths];
		if (paths.length === 0) this.anchorPath = null;
		else if (!this.anchorPath || !paths.includes(this.anchorPath)) {
			this.anchorPath = paths[paths.length - 1] ?? null;
		}
	}

	clearSelection(): void {
		this.selectedPaths = [];
		this.anchorPath = null;
	}

	isSelected(path: string): boolean {
		return this.selectedPaths.includes(path);
	}

	bumpGitRefresh(): void {
		this.gitRefreshSeq += 1;
	}

	/** Rewrite open tabs after a move/copy target change. */
	retargetPath(from: string, to: string): void {
		const prefix = `${from}/`;
		const previousActive = this.activePath;
		const moved: Array<{ from: string; to: string }> = [];
		for (const tab of this.tabs) {
			if (tab.path === from) {
				moved.push({ from: tab.path, to });
				tab.path = to;
				tab.language = languageForPath(to);
			} else if (tab.path.startsWith(prefix)) {
				const next = `${to}${tab.path.slice(from.length)}`;
				moved.push({ from: tab.path, to: next });
				tab.path = next;
				tab.language = languageForPath(tab.path);
			}
		}
		for (const pair of moved) retargetFileModel(pair.from, pair.to);
		this.retargetPanes(moved);
		this.retargetProblems(from, to);
		const diffKeyPairs: Array<{ from: string; to: string }> = [];
		for (const tab of this.diffs) {
			const oldKey = tab.key;
			if (tab.path === from) tab.path = to;
			else if (tab.path.startsWith(prefix)) {
				tab.path = `${to}${tab.path.slice(from.length)}`;
			}
			tab.key = diffKeyFor({ path: tab.path, base: tab.base });
			if (oldKey !== tab.key) diffKeyPairs.push({ from: oldKey, to: tab.key });
		}
		this.retargetDiffPanes(diffKeyPairs);
		// A rename onto an already-open diff key drops the shadowed tab.
		const seenDiffs = new SvelteSet<string>();
		this.diffs = this.diffs.filter((tab) => {
			if (seenDiffs.has(tab.key)) return false;
			seenDiffs.add(tab.key);
			return true;
		});
		const liveDiffKeys = new SvelteSet(this.diffs.map((d) => d.key));
		this.dropDiffsFromPanes(
			new SvelteSet(
				this.panes
					.flatMap((p) => [...p.diffKeys, ...(p.activeDiffKey ? [p.activeDiffKey] : [])])
					.filter((k) => !liveDiffKeys.has(k)),
			),
		);
		// A rename onto an already-open path would duplicate a keyed-each key;
		// keep the first tab and drop the shadowed ones.
		const seenPaths = new SvelteSet<string>();
		const dropped: string[] = [];
		this.tabs = this.tabs.filter((tab) => {
			if (seenPaths.has(tab.path)) {
				dropped.push(tab.path);
				return false;
			}
			seenPaths.add(tab.path);
			return true;
		});
		for (const path of dropped) {
			releaseFileModel(path);
			this.problems.delete(path);
		}
		if (previousActive === from) this.activePath = to;
		else if (previousActive?.startsWith(prefix)) {
			this.activePath = `${to}${previousActive.slice(from.length)}`;
		}
		if (this.activePath && !this.tabs.some((t) => t.path === this.activePath)) {
			this.activePath = this.tabs[0]?.path ?? null;
		}
		this.persistTabs();
	}

	/** Close tabs whose files were removed. */
	closePaths(paths: string[]): void {
		const doomed = new SvelteSet(paths);
		const prefixes = paths.map((p) => `${p}/`);
		const removed: string[] = [];
		this.tabs = this.tabs.filter((tab) => {
			if (doomed.has(tab.path)) {
				this.clearDraft(tab.path);
				removed.push(tab.path);
				return false;
			}
			if (prefixes.some((prefix) => tab.path.startsWith(prefix))) {
				removed.push(tab.path);
				return false;
			}
			return true;
		});
		for (const path of removed) {
			releaseFileModel(path);
			this.problems.delete(path);
		}
		if (removed.length > 0) this.dropPathsFromPanes(new SvelteSet(removed));
		for (const path of paths) this.dropProblemsForPath(path);
		if (this.activePath && !this.tabs.some((t) => t.path === this.activePath)) {
			this.activePath = this.tabs[0]?.path ?? null;
		}
		for (const path of paths) this.dropDiffsForPath(path);
		this.persistTabs();
	}

	setTerminalMaximized(maximized: boolean): void {
		this.terminalMaximized = maximized;
		try {
			sessionStorage.setItem(storageKey('term-max'), maximized ? '1' : '0');
		} catch {
			// Ignore storage failures.
		}
	}

	requestReveal(path: string): void {
		this.revealRequest = path;
	}

	consumeReveal(): string | null {
		const pending = this.revealRequest;
		this.revealRequest = null;
		return pending;
	}

	/** Queue a UI-level IDE command (from the command palette) for the page. */
	requestCommand(command: IdeCommand): void {
		this.commandQueue = [...this.commandQueue, command];
	}

	consumeCommand(): IdeCommand | null {
		const [next, ...rest] = this.commandQueue;
		if (next === undefined) return null;
		this.commandQueue = rest;
		return next;
	}

	/** Ask the file tree to start an inline create input at the workspace root. */
	requestRootCreate(isDir: boolean): void {
		this.rootCreateRequest = { isDir, nonce: (this.rootCreateRequest?.nonce ?? 0) + 1 };
	}

	/** Ask the file tree to open the upload picker for `dir`. */
	requestUpload(dir: string): void {
		this.uploadRequest = { dir, nonce: (this.uploadRequest?.nonce ?? 0) + 1 };
	}

	/** Refresh the version-status table, repository meta and counts. Never throws. */
	async refreshGitStatus(): Promise<void> {
		const [files, meta, counts] = await Promise.all([
			listFiles().catch(() => null),
			getMeta().catch(() => null),
			getStatus().catch(() => null),
		]);
		this.gitMeta = meta;
		this.gitCounts = counts;
		if (files === null) {
			this.gitBadges = new SvelteMap<string, GitBadgeLevel>();
			this.gitBadgesAvailable = false;
			return;
		}
		const next = new SvelteMap<string, GitBadgeLevel>();
		for (const file of files) {
			const level = badgeForFile(file);
			if (level) next.set(file.path, level);
		}
		this.gitBadges = next;
		this.gitBadgesAvailable = true;
	}

	/** Record Monaco marker counts for one file. Zero counts clear the entry. */
	setProblems(path: string, errors: number, warnings: number): void {
		const cleanErrors = Number.isFinite(errors) ? Math.max(0, Math.floor(errors)) : 0;
		const cleanWarnings = Number.isFinite(warnings) ? Math.max(0, Math.floor(warnings)) : 0;
		if (cleanErrors === 0 && cleanWarnings === 0) {
			this.problems.delete(path);
			return;
		}
		this.problems.set(path, { errors: cleanErrors, warnings: cleanWarnings });
	}

	/** Drop cached diagnostics for one file. */
	clearProblems(path: string): void {
		this.problems.delete(path);
	}

	/** Cached diagnostic counts for one file, if any. */
	problemSummary(path: string): ProblemSummary | null {
		return this.problems.get(path) ?? null;
	}

	private problemCountsFor(path: string): ProblemSummary {
		return this.problems.get(path) ?? { errors: 0, warnings: 0 };
	}

	/** Merged git plus diagnostics decoration for one file. */
	fileDecoration(path: string): FileDecoration | null {
		const git = this.gitBadgesAvailable ? (this.gitBadges.get(path) ?? null) : null;
		const counts = this.problemCountsFor(path);
		return resolveFileDecoration({ git, errors: counts.errors, warnings: counts.warnings });
	}

	/** Merged decoration for a directory from changed descendants. */
	dirDecoration(dirPath: string): FileDecoration | null {
		const prefix = dirPath ? `${dirPath}/` : '';
		const levels: GitBadgeLevel[] = [];
		let errors = 0;
		let warnings = 0;
		for (const [path, level] of this.gitBadges) {
			if (prefix && !path.startsWith(prefix)) continue;
			levels.push(level);
		}
		for (const [path, summary] of this.problems) {
			if (prefix && !path.startsWith(prefix)) continue;
			errors += summary.errors;
			warnings += summary.warnings;
		}
		return resolveDirDecoration({ git: aggregateBadges(levels), errors, warnings });
	}

	private retargetProblems(from: string, to: string): void {
		const prefix = `${from}/`;
		const moved: Array<{ from: string; to: string; summary: ProblemSummary }> = [];
		for (const [path, summary] of this.problems) {
			if (path === from) moved.push({ from: path, to, summary });
			else if (path.startsWith(prefix))
				moved.push({ from: path, to: `${to}${path.slice(from.length)}`, summary });
		}
		for (const entry of moved) this.problems.delete(entry.from);
		for (const entry of moved) this.problems.set(entry.to, entry.summary);
	}

	private dropProblemsForPath(path: string): void {
		const prefix = `${path}/`;
		const doomed: string[] = [];
		for (const key of this.problems.keys()) {
			if (key === path || key.startsWith(prefix)) doomed.push(key);
		}
		for (const key of doomed) this.problems.delete(key);
	}
}

export const ide = new IdeStore();
