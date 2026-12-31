import { untrack } from 'svelte';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { releaseFileModel, retargetFileModel } from '#lib/ide/editor-models';
import {
	COMBINED_DIFF_PATH,
	diffKeyFor,
	type CombinedDiffSource,
	type DiffBase,
	type DiffTarget,
} from '#lib/ide/diff-tabs';
import { listFs, readFsFile, writeFsFile, languageForPath } from '#lib/services/fs';
import {
	getCommitFiles,
	getLineCounts,
	getMeta,
	getRefsSummary,
	getStatus,
	listBranches,
	listCommits,
	listFiles,
	listIgnored,
	type BranchEntry,
	type CommitEntry,
	type CommitFileEntry,
	type GitFile,
	type LineCountEntry,
	type RefsSummary,
	type RepoMeta,
	type StatusCounts,
} from '#lib/services/git';
import { git as gitStore } from '#lib/stores/git.svelte';
import { aggregateDirBadges, badgeForFile, type GitBadgeLevel } from '#lib/utils/git-badges';
import {
	resolveDirDecoration,
	resolveFileDecoration,
	type FileDecoration,
	type ProblemEntry,
	type ProblemSummary,
} from '#lib/ide/file-decorations';
import { toasts } from '#lib/stores/toast.svelte';
import { t } from '#lib/i18n';
import {
	directoryNamespace,
	readBackgroundConnections,
	resolveDirectory,
} from '#lib/api/workspace';
import type { FsEntry } from '#lib/services/fs';

/**
 * Connection identity for one IDE object: the absolute workspace directory
 * snapshot, or `''` for directory-less mode. Tabs, listings and diagnostics
 * carry their own snapshot, so switching the main connection never
 * reassigns them and background connections stay usable side by side.
 */
export type IdeConn = string;

/** Main connection snapshot for this tab right now. */
function mainConn(): string {
	try {
		return resolveDirectory() ?? '';
	} catch {
		return '';
	}
}

/** Compound store key namespacing one relative path under one connection. */
export function connKeyOf(conn: IdeConn, path: string): string {
	return `${conn}\n${path}`;
}

/**
 * Whether a git invalidation touches `path`. An empty path set means the
 * whole repository changed. Ancestor and descendant paths count as
 * touching each other: renaming a directory invalidates every path
 * beneath it, and a changed file invalidates its containing views.
 */
export function gitChangeAffectsPath(paths: readonly string[], path: string): boolean {
	if (paths.length === 0) return true;
	for (const changed of paths) {
		if (!changed) continue;
		if (changed === path || changed.startsWith(`${path}/`) || path.startsWith(`${changed}/`)) {
			return true;
		}
	}
	return false;
}

export interface IdeFileTab {
	/** Owning connection directory snapshot (`''` when directory-less). */
	conn: IdeConn;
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
	/** Owning connection directory snapshot (`''` when directory-less). */
	conn: IdeConn;
	path: string;
	base: DiffBase;
	/** Preview tabs are recycled by the next preview open; an explicit pin
	 * (or editing the unstaged side) keeps the tab. */
	preview: boolean;
}

/** A view over the shared document pool. Tabs are referenced by compound
 * key so the same relative path open in two connections stays two tabs
 * with one document each. */
export interface IdePane {
	id: number;
	tabKeys: string[];
	activeKey: string | null;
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

/** History half of one connection's git shard: branches, the loaded commit
 * page window and the per-commit file cache. Invalidations bump `epoch`;
 * the next publish resets the window and clears the cache. */
export interface IdeGitHistory {
	branches: BranchEntry[];
	commits: CommitEntry[];
	hasMore: boolean;
	filesByCommit: Record<string, CommitFileEntry[]>;
	loaded: boolean;
	loading: boolean;
	loadingMore: boolean;
	pending: Promise<void> | null;
	epoch: number;
	loadedEpoch: number;
}

/**
 * One connection's git snapshot shard. Meta, counts and file entries are
 * published together from a single fetch round; `version` increments on
 * every publish so path-bound surfaces (gutter, diff tabs) can tell a
 * working-tree change from a history-only append. `changedPaths` carries
 * the paths of the latest invalidation (empty = whole repository).
 */
export interface IdeGitShard {
	meta: RepoMeta | null;
	counts: StatusCounts | null;
	files: GitFile[] | null;
	/** Repository roots nested below this one, kept out of `files`. */
	nestedRoots: string[];
	loaded: boolean;
	loading: boolean;
	/** Message of the latest meta fetch failure, for page-level gating. */
	error: string | null;
	pending: Promise<void> | null;
	epoch: number;
	loadedEpoch: number;
	version: number;
	changedPaths: string[];
	history: IdeGitHistory;
	/** Side-channel queries; loaded asynchronously without blocking the core
	 * snapshot and invalidated with the same shard epoch. */
	ignored: string[];
	lineCounts: Record<string, LineCountEntry>;
	refs: RefsSummary | null;
	extrasLoaded: boolean;
	extrasLoading: boolean;
	extrasPending: Promise<void> | null;
	extrasEpoch: number;
}

function storageKey(suffix: string): string {
	return `wf.ide.v1.${suffix}`;
}

/** Global tab persistence: entries carry their own connection, so tabs from
 * every open connection restore together instead of following the main one. */
const TABS_STORAGE_KEY = 'wf.ide.v1.tabs';

function readGlobalTabs(): {
	tabs: Array<{ conn: string; path: string }>;
	active: {
		conn: string;
		path: string;
	} | null;
} {
	try {
		if (typeof sessionStorage === 'undefined') return { tabs: [], active: null };
		const raw = sessionStorage.getItem(TABS_STORAGE_KEY);
		if (!raw) return { tabs: [], active: null };
		const parsed = JSON.parse(raw) as {
			tabs?: unknown;
			active?: unknown;
		};
		const tabs = Array.isArray(parsed?.tabs) ? parsed.tabs : [];
		const clean: Array<{ conn: string; path: string }> = [];
		const seen = new SvelteSet<string>();
		for (const entry of tabs) {
			if (typeof entry !== 'object' || entry === null) continue;
			const record = entry as Record<string, unknown>;
			if (typeof record.path !== 'string' || record.path === '') continue;
			if (typeof record.conn !== 'string') continue;
			const key = connKeyOf(record.conn, record.path);
			if (seen.has(key)) continue;
			seen.add(key);
			clean.push({ conn: record.conn, path: record.path });
			if (clean.length >= MAX_OPEN_TABS) break;
		}
		let active: { conn: string; path: string } | null = null;
		const rawActive = parsed?.active;
		if (typeof rawActive === 'object' && rawActive !== null) {
			const record = rawActive as Record<string, unknown>;
			if (typeof record.path === 'string' && typeof record.conn === 'string') {
				active = { conn: record.conn, path: record.path };
			}
		}
		return { tabs: clean, active };
	} catch {
		return { tabs: [], active: null };
	}
}

/** Storage namespace for one connection's drafts. Empty in directory-less
 * mode so previous single-workspace keys keep working. */
function draftNs(connDir: string): string {
	try {
		return directoryNamespace(connDir || undefined);
	} catch {
		return '';
	}
}

/** Tab-scoped keys: open files persist globally with their own connection
 * so every open workspace restores together. */
function writeGlobalTabs(value: unknown): void {
	try {
		if (typeof sessionStorage === 'undefined') return;
		sessionStorage.setItem(TABS_STORAGE_KEY, JSON.stringify(value));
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
const GIT_COMMIT_PAGE = 30;
/** Window merging bursts of git invalidations into one fetch round. */
const GIT_INVALIDATE_COALESCE_MS = 250;
const MAX_DIFF_TABS = 10;
const MAX_PANES = 4;

const TERMINAL_HEIGHT_DEFAULT = 192;
const TERMINAL_HEIGHT_MIN = 120;
const TERMINAL_HEIGHT_MAX = 600;
const LOG_HEIGHT_DEFAULT = 300;
const LOG_HEIGHT_MIN = 160;
const LOG_HEIGHT_MAX = 640;
const LOG_DOCS_STORAGE_KEY = 'wf.ide.v1.log-docs';

export interface IdeLogDoc {
	id: string;
	kind: 'main' | 'file';
	conn: IdeConn;
	path?: string;
}
const SIDEBAR_WIDTH_DEFAULT = 256;
const SIDEBAR_WIDTH_MIN = 160;
const SIDEBAR_WIDTH_MAX = 480;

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
	/** Connection the clipped paths belong to; undefined means the main one. */
	conn?: IdeConn | undefined;
}

export type IdeSidebarView = 'tree' | 'search' | 'outline' | 'problems' | 'git';

export class IdeStore {
	dirs = $state<SvelteMap<string, IdeDirState>>(new SvelteMap());
	/** Shared document pool. Panes reference these tabs by path. */
	tabs = $state<IdeFileTab[]>([]);
	/** Virtual diff tabs. Never persisted: bases go stale with the repo. */
	diffs = $state<IdeDiffTab[]>([]);
	/** Editor panes. The first pane is always present and holds the primary view. */
	panes = $state<IdePane[]>([
		{ id: 1, tabKeys: [], activeKey: null, diffKeys: [], activeDiffKey: null, size: 1 },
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
		return this.active()?.path ?? null;
	}
	set activePath(path: string | null) {
		const pane = this.focusedPane();
		if (path === null) {
			pane.activeKey = null;
			return;
		}
		const tab = this.findTab(path);
		if (tab) this.setPaneActive(pane.id, connKeyOf(tab.conn, tab.path));
	}

	/** Compound key of the focused pane's active tab, if any. */
	get activeKey(): string | null {
		return this.focusedPane().activeKey;
	}

	/** Owning connection of the focused pane's active tab, if any. */
	get activeConn(): IdeConn | null {
		return this.active()?.conn ?? null;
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
			tabKeys: source.activeKey ? [source.activeKey] : [],
			activeKey: source.activeKey,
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
		const keys = new SvelteSet(pane.tabKeys);
		for (const key of keys) this.forceCloseKey(key);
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
	setPaneActive(paneId: number, key: string): void {
		const pane = this.panes.find((p) => p.id === paneId);
		if (!pane || !this.tabs.some((t) => connKeyOf(t.conn, t.path) === key)) return;
		if (!pane.tabKeys.includes(key)) pane.tabKeys.push(key);
		pane.activeKey = key;
		pane.activeDiffKey = null;
	}

	/** Add a diff tab to a pane and focus it there. */
	setPaneActiveDiff(paneId: number, key: string): void {
		const pane = this.panes.find((p) => p.id === paneId);
		if (!pane || !this.diffs.some((d) => d.key === key)) return;
		if (!pane.diffKeys.includes(key)) pane.diffKeys.push(key);
		pane.activeDiffKey = key;
		pane.activeKey = null;
	}

	/** Drop tab keys from every pane, repairing any active pointer that referenced them. */
	private dropKeysFromPanes(removed: ReadonlySet<string>): void {
		for (const pane of this.panes) {
			pane.tabKeys = pane.tabKeys.filter((k) => !removed.has(k));
			if (pane.activeKey && removed.has(pane.activeKey)) {
				pane.activeKey = pane.tabKeys[0] ?? null;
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

	/** Rewrite pane references in place after a rename. Keys already carry
	 * their connection, so same-named files in other workspaces are untouched. */
	private retargetPanes(pairs: Array<{ from: string; to: string }>): void {
		if (pairs.length === 0) return;
		const map: Record<string, string> = Object.create(null);
		for (const pair of pairs) map[pair.from] = pair.to;
		for (const pane of this.panes) {
			pane.tabKeys = pane.tabKeys.map((k) => map[k] ?? k);
			if (pane.activeKey) pane.activeKey = map[pane.activeKey] ?? pane.activeKey;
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
	/** Repo root per connection directory. The main connection entry backs
	 * the legacy `root` accessor used by the title and terminal defaults. */
	rootByConn = $state<SvelteMap<string, string>>(new SvelteMap());
	terminalOpen = $state(false);
	terminalHeight = $state(TERMINAL_HEIGHT_DEFAULT);
	terminalMaximized = $state(false);
	/** Bottom git log panel: mounted like the terminal, hidden instead of disposed. */
	logOpen = $state(false);
	repoManagerOpen = $state(false);
	logHeight = $state(LOG_HEIGHT_DEFAULT);
	logMaximized = $state(false);
	logDocs = $state<IdeLogDoc[]>([{ id: 'main', kind: 'main', conn: '' }]);
	logActiveId = $state('main');
	/** Commit the log panel should select after an external open request. */
	logTargetCommit = $state<string | null>(null);
	sidebarOpen = $state(true);
	sidebarWidth = $state(SIDEBAR_WIDTH_DEFAULT);
	pendingReveal = $state<IdeReveal | null>(null);
	/** Diagnostics and git badges keyed by compound connection key. */
	gitBadges = $state<SvelteMap<string, GitBadgeLevel>>(new SvelteMap());
	problems = $state<SvelteMap<string, ProblemSummary>>(new SvelteMap());
	/** Per-file diagnostic rows behind the counts; entries exist even for info/hint-only files. */
	problemEntries = $state<SvelteMap<string, ProblemEntry[]>>(new SvelteMap());
	revealRequest = $state<{ conn: IdeConn | undefined; path: string } | null>(null);
	commandQueue = $state<IdeCommand[]>([]);
	rootCreateRequest = $state<{ conn: IdeConn | undefined; isDir: boolean; nonce: number } | null>(
		null,
	);
	uploadRequest = $state<{ conn: IdeConn | undefined; dir: string; nonce: number } | null>(null);
	clipboard = $state<IdeClipboard | null>(null);
	selectedPaths = $state<string[]>([]);
	/** Connection the current selection belongs to; null when nothing is selected. */
	selectedConn = $state<IdeConn | null>(null);
	anchorPath = $state<string | null>(null);
	sidebarView = $state<IdeSidebarView>('tree');
	searchTab = $state<'files' | 'content'>('files');
	/** Centered quick-open overlay, toggled by Mod+P. */
	quickOpenOpen = $state(false);
	/** Most recently closed file tabs, newest last; bounded for session use. */
	recentlyClosed = $state<Array<{ conn: IdeConn; path: string }>>([]);
	/** Per-connection git snapshot shards keyed by connection directory. Meta,
	 * counts, file entries and history publish from this single owner so
	 * every surface reads one consistent point in time. */
	gitShards = $state<SvelteMap<string, IdeGitShard>>(new SvelteMap());
	private gitTimers = new SvelteMap<string, ReturnType<typeof setTimeout>>();
	private gitWatches = new SvelteMap<string, () => void>();

	constructor() {
		this.restoreTabs();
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
			this.logOpen = sessionStorage.getItem(storageKey('log')) === '1';
			const logHeight = Number(
				sessionStorage.getItem(storageKey('log-height')) ?? String(LOG_HEIGHT_DEFAULT),
			);
			if (
				Number.isFinite(logHeight) &&
				logHeight >= LOG_HEIGHT_MIN &&
				logHeight <= LOG_HEIGHT_MAX
			) {
				this.logHeight = logHeight;
			}
			this.logMaximized = sessionStorage.getItem(storageKey('log-max')) === '1';
			this.restoreLogDocs();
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
		}
		this.restoreDrafts();
	}

	/** Main connection directory snapshot right now (`''` when directory-less). */
	mainDir(): IdeConn {
		return mainConn();
	}

	/** Every open connection directory: main first, then backgrounds.
	 * Drives the stacked file-tree sections. */
	connectionDirs(): IdeConn[] {
		const main = this.mainDir();
		const rest = readBackgroundConnections().filter((dir) => dir !== main);
		return [main, ...rest];
	}

	/** Per-call service scope for one connection. `undefined` means the
	 * current main; every background caller passes its own directory. */
	scopeOf(conn?: IdeConn): { directory?: string } {
		const resolved = conn === undefined ? this.mainDir() : conn;
		return resolved ? { directory: resolved } : {};
	}

	/** Directory header value for one connection, if any. */
	directoryOf(conn?: IdeConn): string | undefined {
		const resolved = conn === undefined ? this.mainDir() : conn;
		return resolved || undefined;
	}

	/** Repo root recorded for one connection (`undefined` = current main). */
	rootFor(conn?: IdeConn): string {
		return this.rootByConn.get(conn === undefined ? this.mainDir() : conn) ?? '';
	}

	/** Legacy main-root accessor used by the title and terminal defaults. */
	get root(): string {
		return this.rootFor();
	}

	setRoot(root: string, conn?: IdeConn): void {
		this.rootByConn.set(conn === undefined ? this.mainDir() : conn, root);
	}

	/** Repo meta recorded for one connection (`undefined` = current main). */
	gitMetaFor(conn?: IdeConn): RepoMeta | null {
		return this.gitShards.get(this.resolveConn(conn))?.meta ?? null;
	}

	/** Status counts recorded for one connection (`undefined` = current main). */
	gitCountsFor(conn?: IdeConn): StatusCounts | null {
		return this.gitShards.get(this.resolveConn(conn))?.counts ?? null;
	}

	/** Find one tab by connection and path. `undefined` connection prefers a
	 * main-connection tab so bare-path callers keep working. */
	findTab(path: string, conn?: IdeConn): IdeFileTab | undefined {
		if (conn !== undefined) return this.tabs.find((t) => t.conn === conn && t.path === path);
		const main = this.mainDir();
		return (
			this.tabs.find((t) => t.path === path && t.conn === main) ??
			this.tabs.find((t) => t.path === path)
		);
	}

	/** Find one tab by its compound pane key. */
	tabByKey(key: string): IdeFileTab | undefined {
		return this.tabs.find((t) => connKeyOf(t.conn, t.path) === key);
	}

	private restoreTabs(): void {
		// Session storage is untrusted: entries carry their own connection and
		// duplicates are dropped so a keyed each block can never throw
		// each_key_duplicate.
		const saved = readGlobalTabs();
		if (saved.tabs.length > 0) {
			this.tabs = saved.tabs.map(({ conn, path }) => ({
				conn,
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
			const primary = this.focusedPane();
			primary.tabKeys = this.tabs.map((t) => connKeyOf(t.conn, t.path));
			const activeKey =
				saved.active && primary.tabKeys.includes(connKeyOf(saved.active.conn, saved.active.path))
					? connKeyOf(saved.active.conn, saved.active.path)
					: (primary.tabKeys[0] ?? null);
			primary.activeKey = activeKey;
		}
	}

	private persistTabs(): void {
		const active = this.active();
		writeGlobalTabs({
			tabs: this.tabs.map((t) => ({ conn: t.conn, path: t.path })),
			active: active ? { conn: active.conn, path: active.path } : null,
		});
	}

	/** Resolve the effective connection directory (`undefined` = current main). */
	private resolveConn(conn?: IdeConn): IdeConn {
		return conn === undefined ? this.mainDir() : conn;
	}

	dirState(conn: IdeConn | undefined, path: string): IdeDirState {
		const key = connKeyOf(this.resolveConn(conn), path);
		const hit = this.dirs.get(key);
		if (hit) return hit;
		// First-seen dirs are created here too: the write runs untracked so
		// template and derived callers never throw state_unsafe_mutation.
		return untrack(() => {
			let state = this.dirs.get(key);
			if (!state) {
				state = {
					entries: null,
					loading: false,
					error: null,
					loaded: false,
					pending: null,
					epoch: 0,
				};
				this.dirs.set(key, state);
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
	private publishDir(conn: IdeConn, path: string, state: IdeDirState): IdeDirState {
		const snapshot: IdeDirState = { ...state };
		this.dirs.set(connKeyOf(conn, path), snapshot);
		return snapshot;
	}

	async loadDir(conn: IdeConn | undefined, path: string, force = false): Promise<void> {
		const resolved = this.resolveConn(conn);
		let state = this.dirState(resolved, path);
		if (state.loading) {
			// A forced reload joins the in-flight fetch instead of dropping
			// itself: structural mutations must never lose their tree refresh.
			if (!force || !state.pending) return;
			try {
				await state.pending;
			} catch {
				// A failed stale fetch must not block the fresh load below.
			}
			state = this.dirState(resolved, path);
			if (state.loaded && !force) return;
		} else if (state.loaded && !force) {
			return;
		}
		// Loop: an invalidate that lands while fetching voids the rows just
		// read, so re-read instead of publishing a stale tree.
		const scope = this.scopeOf(resolved);
		for (;;) {
			state = this.dirState(resolved, path);
			const seen = state.epoch;
			state.loading = true;
			state.error = null;
			state = this.publishDir(resolved, path, state);
			let entries: FsEntry[] | null = null;
			let failure: unknown = null;
			const pending = listFs(path, scope).then(
				(rows) => {
					entries = rows;
				},
				(e) => {
					failure = e;
				},
			);
			state.pending = pending;
			await pending;
			state = this.dirState(resolved, path);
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
			this.publishDir(resolved, path, state);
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
	invalidateDir(conn: IdeConn | undefined, path: string): void {
		const state = this.dirs.get(connKeyOf(this.resolveConn(conn), path));
		if (state) {
			state.loaded = false;
			state.entries = null;
			// In-flight fetches that span this invalidate re-read on completion
			// instead of publishing rows from before the mutation.
			state.epoch += 1;
		}
	}

	active(): IdeFileTab | null {
		const key = this.focusedPane().activeKey;
		if (!key) return this.tabs[0] ?? null;
		return this.tabByKey(key) ?? null;
	}

	isDirty(conn: IdeConn | undefined, path: string): boolean {
		const resolved = this.resolveConn(conn);
		const tab = this.tabs.find((t) => t.conn === resolved && t.path === path);
		return tab ? tab.content !== tab.original : false;
	}

	get dirtyPaths(): string[] {
		return this.tabs.filter((t) => t.content !== t.original).map((t) => t.path);
	}

	/** Open one diff tab per file per base per connection. Repeat opens focus
	 * the tab; a preview open recycles the previous unpinned preview tab. */
	openDiff(target: DiffTarget & { conn?: IdeConn }, options?: { preview?: boolean }): void {
		const conn = this.resolveConn(target.conn);
		const key = diffKeyFor({ ...target, conn });
		const preview = options?.preview ?? false;
		const hit = this.diffs.find((d) => d.key === key);
		if (hit) {
			if (!preview) hit.preview = false;
			this.setPaneActiveDiff(this.focusedPaneId, key);
			return;
		}
		if (preview) {
			const previous = this.diffs.find((d) => d.preview);
			if (previous && previous.key !== key) {
				this.diffs = this.diffs.filter((d) => d !== previous);
				this.dropDiffsFromPanes(new SvelteSet([previous.key]));
			}
		}
		this.diffs.push({ key, conn, path: target.path, base: { ...target.base }, preview });
		while (this.diffs.length > MAX_DIFF_TABS) {
			const victim =
				this.diffs.find((d) => d.key !== key && !d.preview) ??
				this.diffs.find((d) => d.key !== key);
			if (!victim) break;
			this.diffs = this.diffs.filter((d) => d !== victim);
			this.dropDiffsFromPanes(new SvelteSet([victim.key]));
		}
		this.setPaneActiveDiff(this.focusedPaneId, key);
	}

	/** Open one combined multi-file diff tab for a source (all uncommitted
	 * changes, one commit, a range, or several commits). */
	openCombinedDiff(
		source: CombinedDiffSource,
		options?: { conn?: IdeConn; preview?: boolean },
	): void {
		this.openDiff(
			{ path: COMBINED_DIFF_PATH, base: { kind: 'combined', source }, conn: options?.conn },
			{ preview: options?.preview },
		);
	}

	/** Pin a preview diff tab so later preview opens leave it alone. */
	pinDiff(key: string): void {
		const tab = this.diffs.find((d) => d.key === key);
		if (tab) tab.preview = false;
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

	/** Owning connection of the visible diff tab, if any. */
	diffTargetConn(): IdeConn | null {
		return this.activeDiff()?.conn ?? null;
	}

	private dropDiffsForPath(conn: IdeConn, path: string): void {
		const prefix = `${path}/`;
		const doomed = this.diffs.filter(
			(d) => d.conn === conn && (d.path === path || d.path.startsWith(prefix)),
		);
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
		conn?: IdeConn,
	): Promise<void> {
		const resolved = this.resolveConn(conn);
		const lineNo = line !== undefined && line !== null && line >= 1 ? Math.floor(line) : null;
		const colNo = col !== undefined && col !== null && col >= 1 ? Math.floor(col) : null;
		if (lineNo !== null || colNo !== null) {
			this.pendingReveal = { path, line: lineNo, col: colNo };
		} else if (this.pendingReveal?.path === path) {
			this.pendingReveal = null;
		}
		const existing = this.tabs.find((t) => t.conn === resolved && t.path === path);
		if (existing) {
			this.setPaneActive(this.focusedPaneId, connKeyOf(existing.conn, existing.path));
			if (!preview) existing.preview = false;
			if (existing.loading) await this.loadFile(existing.path, false, existing.conn);
			this.persistTabs();
			return;
		}
		const tab: IdeFileTab = {
			conn: resolved,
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
				if (replaced && connKeyOf(replaced.conn, replaced.path) !== connKeyOf(tab.conn, tab.path)) {
					releaseFileModel(replaced.conn, replaced.path);
					this.dropKeysFromPanes(new SvelteSet([connKeyOf(replaced.conn, replaced.path)]));
				}
			} else this.tabs.push(tab);
		} else {
			this.tabs.push(tab);
		}
		this.evictExcessTabs(connKeyOf(tab.conn, tab.path));
		this.setPaneActive(this.focusedPaneId, connKeyOf(tab.conn, tab.path));
		this.persistTabs();
		await this.loadFile(tab.path, false, tab.conn);
	}

	/** Ensure a file tab exists without focusing it. The editable diff
	 * side reuses the file model, so unstaged diffs need the tab loaded
	 * even when the user never opened the file. */
	async ensureFileTab(path: string, conn?: IdeConn): Promise<void> {
		const resolved = this.resolveConn(conn);
		const existing = this.tabs.find((t) => t.conn === resolved && t.path === path);
		if (existing) {
			if (existing.loading) await this.loadFile(existing.path, false, existing.conn);
			return;
		}
		const tab: IdeFileTab = {
			conn: resolved,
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
		this.evictExcessTabs(connKeyOf(tab.conn, tab.path));
		this.persistTabs();
		await this.loadFile(tab.path, false, tab.conn);
	}

	private evictExcessTabs(keepKey: string): void {
		let evicted = 0;
		const activeKey = this.focusedPane().activeKey;
		while (this.tabs.length > MAX_OPEN_TABS) {
			const victim = this.tabs.find(
				(t) =>
					connKeyOf(t.conn, t.path) !== keepKey &&
					connKeyOf(t.conn, t.path) !== activeKey &&
					t.content === t.original,
			);
			if (!victim) return;
			this.tabs = this.tabs.filter((t) => t !== victim);
			this.dropKeysFromPanes(new SvelteSet([connKeyOf(victim.conn, victim.path)]));
			releaseFileModel(victim.conn, victim.path);
			this.deleteProblemKey(connKeyOf(victim.conn, victim.path));
			evicted += 1;
		}
		if (evicted > 0) {
			toasts.warning(t('page.ide.tabLimitTitle', { count: evicted }));
		}
	}

	async loadFile(path: string, silent = false, conn?: IdeConn): Promise<void> {
		const tab = this.findTab(path, conn);
		if (!tab) return;
		const scope = this.scopeOf(tab.conn);
		const background = silent && tab.content !== '';
		if (!background) {
			tab.loading = true;
		}
		tab.error = null;
		try {
			const file = await readFsFile(path, scope);
			tab.isBinary = file.is_binary;
			tab.truncated = file.truncated ?? false;
			tab.hash = file.hash ?? null;
			const serverContent = file.is_binary ? '' : (file.content ?? '');
			const drafts = this.readDrafts(tab.conn);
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
				this.clearDraft(tab.conn, path);
			}
		} catch (e) {
			tab.error = e instanceof Error ? e.message : String(e);
		} finally {
			tab.loading = false;
		}
	}

	updateContent(path: string, content: string, conn?: IdeConn): void {
		const tab = this.findTab(path, conn);
		if (tab) {
			tab.content = content;
			this.persistDraft(tab.conn, path, content, tab.original);
		}
	}

	/**
	 * Reflect a write performed outside the editor (e.g. search replace) onto
	 * an open tab. Clean tabs adopt the new disk content directly; dirty tabs
	 * are left untouched so a local draft is never silently discarded. Returns
	 * false when the tab is dirty or absent, letting the caller warn the user.
	 */
	applyExternalWrite(path: string, content: string, hash: string, conn?: IdeConn): boolean {
		const tab = this.findTab(path, conn);
		if (!tab || tab.content !== tab.original) return false;
		tab.content = content;
		tab.original = content;
		tab.hash = hash || null;
		this.clearDraft(tab.conn, path);
		return true;
	}

	moveTab(fromKey: string, toKey: string): void {
		if (fromKey === toKey) return;
		const entries = [...this.tabs];
		const fromIndex = entries.findIndex((t) => connKeyOf(t.conn, t.path) === fromKey);
		const toIndex = entries.findIndex((t) => connKeyOf(t.conn, t.path) === toKey);
		if (fromIndex < 0 || toIndex < 0) return;
		const [moved] = entries.splice(fromIndex, 1);
		if (!moved) return;
		const target = fromIndex < toIndex ? toIndex - 1 : toIndex;
		entries.splice(target, 0, moved);
		this.tabs = entries;
		const pane = this.focusedPane();
		const paneFrom = pane.tabKeys.indexOf(fromKey);
		const paneTo = pane.tabKeys.indexOf(toKey);
		if (paneFrom >= 0 && paneTo >= 0) {
			const order = [...pane.tabKeys];
			const [movedKey] = order.splice(paneFrom, 1);
			if (movedKey) order.splice(paneFrom < paneTo ? paneTo - 1 : paneTo, 0, movedKey);
			pane.tabKeys = order;
		}
		this.persistTabs();
	}

	private draftKey(conn: IdeConn): string {
		return `wf.ide.drafts.v1${draftNs(conn)}`;
	}

	private readDrafts(conn: IdeConn): Record<string, { content: string; savedAt: number }> {
		try {
			const raw = localStorage.getItem(this.draftKey(conn));
			if (!raw) return {};
			const parsed = JSON.parse(raw) as Record<string, { content: string; savedAt: number }>;
			if (typeof parsed !== 'object' || parsed === null) return {};
			return parsed;
		} catch {
			return {};
		}
	}

	private persistDraft(conn: IdeConn, path: string, content: string, original: string): void {
		try {
			if (typeof localStorage === 'undefined') return;
			const drafts = this.readDrafts(conn);
			if (content === original) {
				if (path in drafts) {
					delete drafts[path];
					localStorage.setItem(this.draftKey(conn), JSON.stringify(drafts));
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
			localStorage.setItem(this.draftKey(conn), JSON.stringify(drafts));
		} catch {
			// Draft persistence is best-effort.
		}
	}

	private restoreDrafts(): void {
		try {
			if (typeof localStorage === 'undefined') return;
			for (const tab of this.tabs) {
				const draft = this.readDrafts(tab.conn)[tab.path];
				if (draft && typeof draft.content === 'string') {
					tab.content = draft.content;
					tab.original = '';
				}
			}
		} catch {
			// Corrupt drafts never block startup.
		}
	}

	private clearDraft(conn: IdeConn, path: string): void {
		try {
			if (typeof localStorage === 'undefined') return;
			const drafts = this.readDrafts(conn);
			if (path in drafts) {
				delete drafts[path];
				localStorage.setItem(this.draftKey(conn), JSON.stringify(drafts));
			}
		} catch {
			// Ignore storage failures.
		}
	}

	async saveFile(path: string, force = false, conn?: IdeConn): Promise<boolean> {
		const tab = this.findTab(path, conn);
		if (!tab || tab.saving || tab.isBinary || tab.truncated) return false;
		tab.saving = true;
		tab.error = null;
		try {
			const saved = await writeFsFile(
				path,
				tab.content,
				force ? undefined : (tab.hash ?? undefined),
				this.scopeOf(tab.conn),
			);
			tab.original = tab.content;
			tab.hash = saved.hash ?? tab.hash;
			this.clearDraft(tab.conn, path);
			this.invalidateGit(tab.conn, [path]);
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

	private rememberClosed(conn: IdeConn, path: string): void {
		this.recentlyClosed = [
			...this.recentlyClosed.filter(
				(item) => connKeyOf(item.conn, item.path) !== connKeyOf(conn, path),
			),
			{ conn, path },
		].slice(-10);
	}

	closeFile(path: string, conn?: IdeConn): boolean {
		const tab = this.findTab(path, conn);
		if (!tab) return true;
		if (tab.content !== tab.original) return false;
		this.tabs = this.tabs.filter((t) => t !== tab);
		this.dropKeysFromPanes(new SvelteSet([connKeyOf(tab.conn, tab.path)]));
		this.rememberClosed(tab.conn, tab.path);
		releaseFileModel(tab.conn, tab.path);
		this.deleteProblemKey(connKeyOf(tab.conn, tab.path));
		this.persistTabs();
		return true;
	}

	/** Force-close one tab by its compound pane key. */
	forceCloseKey(key: string): void {
		const tab = this.tabByKey(key);
		if (tab) this.forceClose(tab.path, tab.conn);
	}

	forceClose(path: string, conn?: IdeConn): void {
		const tab = this.findTab(path, conn);
		if (!tab) return;
		this.tabs = this.tabs.filter((t) => t !== tab);
		this.dropKeysFromPanes(new SvelteSet([connKeyOf(tab.conn, tab.path)]));
		this.rememberClosed(tab.conn, tab.path);
		this.dropDiffsForPath(tab.conn, tab.path);
		releaseFileModel(tab.conn, tab.path);
		this.deleteProblemKey(connKeyOf(tab.conn, tab.path));
		this.clearDraft(tab.conn, tab.path);
		this.persistTabs();
	}

	/** Close every clean tab of one connection except `path`; dirty tabs stay open. */
	closeOtherTabs(path: string, conn?: IdeConn): { closed: number; kept: number } {
		const resolved = this.resolveConn(conn);
		const targets = this.tabs.filter(
			(t) => t.conn === resolved && t.path !== path && t.content === t.original,
		);
		for (const tab of targets) this.forceClose(tab.path, tab.conn);
		this.setPaneActive(this.focusedPaneId, connKeyOf(resolved, path));
		this.persistTabs();
		return {
			closed: targets.length,
			kept: this.tabs.filter((t) => !(t.conn === resolved && t.path === path)).length,
		};
	}

	/** Close every clean tab of one connection; dirty tabs stay open. */
	closeAllTabs(conn?: IdeConn): { closed: number; kept: number } {
		const resolved = this.resolveConn(conn);
		const targets = this.tabs.filter((t) => t.conn === resolved && t.content === t.original);
		for (const tab of targets) this.forceClose(tab.path, tab.conn);
		return { closed: targets.length, kept: this.tabs.length };
	}

	/** Restore the most recently closed tab and focus it. */
	reopenClosed(): string | null {
		for (let index = this.recentlyClosed.length - 1; index >= 0; index -= 1) {
			const entry = this.recentlyClosed[index];
			if (!entry) continue;
			this.recentlyClosed = this.recentlyClosed.filter(
				(item) => connKeyOf(item.conn, item.path) !== connKeyOf(entry.conn, entry.path),
			);
			if (this.tabs.some((t) => t.conn === entry.conn && t.path === entry.path)) {
				this.setPaneActive(this.focusedPaneId, connKeyOf(entry.conn, entry.path));
				this.persistTabs();
				return entry.path;
			}
			void this.openFile(entry.path, false, null, null, entry.conn);
			return entry.path;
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

	private restoreLogDocs(): void {
		try {
			if (typeof sessionStorage === 'undefined') return;
			const raw = sessionStorage.getItem(LOG_DOCS_STORAGE_KEY);
			if (!raw) return;
			const parsed = JSON.parse(raw) as unknown;
			if (!Array.isArray(parsed)) return;
			const docs: IdeLogDoc[] = [{ id: 'main', kind: 'main', conn: '' }];
			for (const entry of parsed) {
				if (!entry || typeof entry !== 'object') continue;
				const row = entry as Record<string, unknown>;
				if (row.kind !== 'file' || typeof row.path !== 'string' || !row.path) continue;
				const conn = typeof row.conn === 'string' ? row.conn : '';
				const id = `file:${conn}\n${row.path}`;
				if (docs.some((doc) => doc.id === id)) continue;
				docs.push({ id, kind: 'file', conn, path: row.path });
				if (docs.length >= 24) break;
			}
			this.logDocs = docs;
			const active = sessionStorage.getItem(storageKey('log-active')) ?? '';
			this.logActiveId = docs.some((doc) => doc.id === active) ? active : 'main';
		} catch {
			// Session storage is untrusted; drop malformed log documents.
		}
	}

	private persistLogDocs(): void {
		try {
			if (typeof sessionStorage === 'undefined') return;
			sessionStorage.setItem(
				LOG_DOCS_STORAGE_KEY,
				JSON.stringify(
					this.logDocs
						.filter((doc) => doc.kind === 'file')
						.map((doc) => ({ kind: doc.kind, conn: doc.conn, path: doc.path })),
				),
			);
			sessionStorage.setItem(storageKey('log-active'), this.logActiveId);
		} catch {
			// Ignore storage failures.
		}
	}

	setLogOpen(open: boolean): void {
		this.logOpen = open;
		try {
			if (typeof sessionStorage !== 'undefined') {
				sessionStorage.setItem(storageKey('log'), open ? '1' : '0');
			}
		} catch {
			// Ignore storage failures.
		}
	}

	openRepoManager(): void {
		this.repoManagerOpen = true;
	}

	closeRepoManager(): void {
		this.repoManagerOpen = false;
	}

	openLog(): void {
		this.setLogOpen(true);
		if (!this.logDocs.some((doc) => doc.id === 'main')) {
			this.logDocs = [{ id: 'main', kind: 'main', conn: '' }, ...this.logDocs];
		}
		this.logActiveId = 'main';
		this.persistLogDocs();
	}

	openLogAtCommit(commitId: string): void {
		this.logTargetCommit = commitId;
		this.openLog();
	}

	openFileHistory(path: string, conn?: IdeConn): void {
		const resolved = this.resolveConn(conn);
		const id = `file:${resolved}\n${path}`;
		if (!this.logDocs.some((doc) => doc.id === id)) {
			this.logDocs = [...this.logDocs, { id, kind: 'file', conn: resolved, path }];
		}
		this.logActiveId = id;
		this.setLogOpen(true);
		this.persistLogDocs();
	}

	closeLogDoc(id: string): void {
		if (id === 'main') return;
		this.logDocs = this.logDocs.filter((doc) => doc.id !== id);
		if (this.logActiveId === id) this.logActiveId = 'main';
		this.persistLogDocs();
	}

	setLogActive(id: string): void {
		if (!this.logDocs.some((doc) => doc.id === id)) return;
		this.logActiveId = id;
		this.persistLogDocs();
	}

	consumeLogTarget(): string | null {
		const commit = this.logTargetCommit;
		this.logTargetCommit = null;
		return commit;
	}

	setLogHeight(height: number): void {
		const clamped = Math.min(LOG_HEIGHT_MAX, Math.max(LOG_HEIGHT_MIN, Math.round(height)));
		this.logHeight = clamped;
		try {
			if (typeof sessionStorage !== 'undefined') {
				sessionStorage.setItem(storageKey('log-height'), String(clamped));
			}
		} catch {
			// Ignore storage failures.
		}
	}

	resetLogHeight(): void {
		this.setLogHeight(LOG_HEIGHT_DEFAULT);
	}

	setLogMaximized(maximized: boolean): void {
		this.logMaximized = maximized;
		try {
			if (typeof sessionStorage !== 'undefined') {
				sessionStorage.setItem(storageKey('log-max'), maximized ? '1' : '0');
			}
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

	resetTerminalHeight(): void {
		this.setTerminalHeight(TERMINAL_HEIGHT_DEFAULT);
	}

	setClipboard(next: IdeClipboard | null): void {
		this.clipboard = next ? { mode: next.mode, paths: [...next.paths] } : null;
	}

	clearClipboard(): void {
		this.clipboard = null;
	}

	setSelection(paths: string[], conn?: IdeConn): void {
		this.selectedPaths = [...paths];
		this.selectedConn = paths.length > 0 ? this.resolveConn(conn) : null;
		if (paths.length === 0) this.anchorPath = null;
		else if (!this.anchorPath || !paths.includes(this.anchorPath)) {
			this.anchorPath = paths[paths.length - 1] ?? null;
		}
	}

	clearSelection(): void {
		this.selectedPaths = [];
		this.selectedConn = null;
		this.anchorPath = null;
	}

	isSelected(path: string, conn?: IdeConn): boolean {
		if (conn !== undefined && this.selectedConn !== null && this.selectedConn !== conn) {
			return false;
		}
		return this.selectedPaths.includes(path);
	}

	/** Rewrite open tabs after a move/copy target change, scoped to one connection. */
	retargetPath(from: string, to: string, conn?: IdeConn): void {
		const resolved = this.resolveConn(conn);
		const prefix = `${from}/`;
		const previousActive = this.active();
		const moved: Array<{ from: string; to: string }> = [];
		for (const tab of this.tabs) {
			if (tab.conn !== resolved) continue;
			if (tab.path === from) {
				moved.push({
					from: connKeyOf(tab.conn, tab.path),
					to: connKeyOf(tab.conn, to),
				});
				tab.path = to;
				tab.language = languageForPath(to);
			} else if (tab.path.startsWith(prefix)) {
				const next = `${to}${tab.path.slice(from.length)}`;
				moved.push({ from: connKeyOf(tab.conn, tab.path), to: connKeyOf(tab.conn, next) });
				tab.path = next;
				tab.language = languageForPath(tab.path);
			}
		}
		for (const pair of moved) retargetFileModel(pair.from, pair.to);
		this.retargetPanes(moved);
		this.retargetProblems(resolved, from, to);
		const diffKeyPairs: Array<{ from: string; to: string }> = [];
		for (const tab of this.diffs) {
			if (tab.conn !== resolved) continue;
			const oldKey = tab.key;
			if (tab.path === from) tab.path = to;
			else if (tab.path.startsWith(prefix)) {
				tab.path = `${to}${tab.path.slice(from.length)}`;
			}
			tab.key = diffKeyFor({ conn: tab.conn, path: tab.path, base: tab.base });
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
		// A rename onto an already-open key would duplicate a keyed-each key;
		// keep the first tab and drop the shadowed ones.
		const seenKeys = new SvelteSet<string>();
		const droppedKeys: string[] = [];
		this.tabs = this.tabs.filter((tab) => {
			const key = connKeyOf(tab.conn, tab.path);
			if (seenKeys.has(key)) {
				droppedKeys.push(key);
				return false;
			}
			seenKeys.add(key);
			return true;
		});
		for (const key of droppedKeys) {
			const [conn = '', ...rest] = key.split('\n');
			releaseFileModel(conn, rest.join('\n'));
			this.deleteProblemKey(key);
		}
		const active = this.active();
		if (active && previousActive && active.conn === previousActive.conn) {
			if (previousActive.path === from)
				this.setPaneActive(this.focusedPaneId, connKeyOf(active.conn, to));
			else if (previousActive.path.startsWith(prefix)) {
				this.setPaneActive(
					this.focusedPaneId,
					connKeyOf(active.conn, `${to}${previousActive.path.slice(from.length)}`),
				);
			}
		}
		if (!this.active() && this.tabs.length > 0) {
			const first = this.tabs[0]!;
			this.setPaneActive(this.focusedPaneId, connKeyOf(first.conn, first.path));
		}
		this.persistTabs();
	}

	/** Close tabs whose files were removed, scoped to one connection. */
	closePaths(paths: string[], conn?: IdeConn): void {
		const resolved = this.resolveConn(conn);
		const doomed = new SvelteSet(paths);
		const prefixes = paths.map((p) => `${p}/`);
		const removed: string[] = [];
		this.tabs = this.tabs.filter((tab) => {
			if (tab.conn !== resolved) return true;
			if (doomed.has(tab.path)) {
				this.clearDraft(tab.conn, tab.path);
				removed.push(connKeyOf(tab.conn, tab.path));
				return false;
			}
			if (prefixes.some((prefix) => tab.path.startsWith(prefix))) {
				removed.push(connKeyOf(tab.conn, tab.path));
				return false;
			}
			return true;
		});
		for (const key of removed) {
			const [connDir = '', ...rest] = key.split('\n');
			releaseFileModel(connDir, rest.join('\n'));
			this.deleteProblemKey(key);
		}
		if (removed.length > 0) this.dropKeysFromPanes(new SvelteSet(removed));
		for (const path of paths) this.dropProblemsForPath(resolved, path);
		if (!this.active() && this.tabs.length > 0) {
			const first = this.tabs[0]!;
			this.setPaneActive(this.focusedPaneId, connKeyOf(first.conn, first.path));
		}
		for (const path of paths) this.dropDiffsForPath(resolved, path);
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

	requestReveal(path: string, conn?: IdeConn): void {
		this.revealRequest = { conn, path };
	}

	consumeReveal(): { conn: IdeConn | undefined; path: string } | null {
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

	/** Ask the file tree to start an inline create input at a connection root. */
	requestRootCreate(isDir: boolean, conn?: IdeConn): void {
		this.rootCreateRequest = { conn, isDir, nonce: (this.rootCreateRequest?.nonce ?? 0) + 1 };
	}

	/** Ask the file tree to open the upload picker for `dir` on one connection. */
	requestUpload(dir: string, conn?: IdeConn): void {
		this.uploadRequest = { conn, dir, nonce: (this.uploadRequest?.nonce ?? 0) + 1 };
	}

	/**
	 * Shard for one connection, created on first sight the same way
	 * directory listings are: the creation write runs untracked so
	 * template and derived callers never throw state_unsafe_mutation.
	 */
	gitShard(conn?: IdeConn): IdeGitShard {
		const resolved = this.resolveConn(conn);
		const hit = this.gitShards.get(resolved);
		if (hit) return hit;
		return untrack(() => {
			let shard = this.gitShards.get(resolved);
			if (!shard) {
				shard = {
					meta: null,
					counts: null,
					files: null,
					nestedRoots: [],
					loaded: false,
					loading: false,
					error: null,
					pending: null,
					epoch: 0,
					loadedEpoch: -1,
					version: 0,
					changedPaths: [],
					history: {
						branches: [],
						commits: [],
						hasMore: false,
						filesByCommit: {},
						loaded: false,
						loading: false,
						loadingMore: false,
						pending: null,
						epoch: 0,
						loadedEpoch: -1,
					},
					ignored: [],
					lineCounts: {},
					refs: null,
					extrasLoaded: false,
					extrasLoading: false,
					extrasPending: null,
					extrasEpoch: -1,
				};
				this.gitShards.set(resolved, shard);
			}
			return shard;
		});
	}

	/** Publish a shard snapshot so template readers see the new rows. Map
	 * values are not deeply reactive, so every user-visible transition
	 * replaces the entry, mirroring directory listings. */
	private publishGitShard(conn: IdeConn, shard: IdeGitShard): IdeGitShard {
		const snapshot: IdeGitShard = { ...shard };
		this.gitShards.set(conn, snapshot);
		return snapshot;
	}

	private clearGitBadges(conn: IdeConn): void {
		for (const key of [...this.gitBadges.keys()]) {
			if (key === conn || key.startsWith(`${conn}\n`)) this.gitBadges.delete(key);
		}
	}

	/** Publish counter of one connection's working-tree snapshot. */
	gitVersion(conn?: IdeConn): number {
		return this.gitShards.get(this.resolveConn(conn))?.version ?? 0;
	}

	/** Paths named by the latest invalidation of one connection (empty =
	 * whole repository). */
	gitChangedPaths(conn?: IdeConn): string[] {
		return this.gitShards.get(this.resolveConn(conn))?.changedPaths ?? [];
	}

	/**
	 * Register change notifications for one connection for the page
	 * lifetime. A directory change only invalidates the matching shard;
	 * the coalescing loader decides when to actually refetch.
	 */
	watchGit(conn?: IdeConn): void {
		const resolved = this.resolveConn(conn);
		if (this.gitWatches.has(resolved)) return;
		const unsubscribe = gitStore.subscribeDirectory(resolved, (_directory, paths) => {
			this.invalidateGit(resolved, [...paths]);
		});
		this.gitWatches.set(resolved, unsubscribe);
	}

	/**
	 * Register that one connection's snapshot is stale. Bursts coalesce
	 * into one fetch round after a short window; an invalidation landing
	 * mid-flight voids that round and the loader re-reads. Connections
	 * without any consumer only record the stale epoch. `paths` empty or
	 * omitted means the whole repository changed.
	 */
	invalidateGit(conn?: IdeConn, paths?: string[]): void {
		const resolved = this.resolveConn(conn);
		const shard = this.gitShard(resolved);
		shard.epoch += 1;
		shard.history.epoch += 1;
		if (!paths || paths.length === 0) {
			shard.changedPaths = [];
		} else if (shard.changedPaths.length === 0) {
			shard.changedPaths = [...paths];
		} else {
			shard.changedPaths = [...new SvelteSet([...shard.changedPaths, ...paths])];
		}
		const interested = shard.loaded || shard.loading || this.gitWatches.has(resolved);
		if (!interested || this.gitTimers.has(resolved)) return;
		const timer = setTimeout(() => {
			this.gitTimers.delete(resolved);
			void this.loadGitSnapshot(resolved, false);
		}, GIT_INVALIDATE_COALESCE_MS);
		this.gitTimers.set(resolved, timer);
	}

	/** Force-refresh one connection's snapshot now, skipping the coalescing
	 * window. Manual refresh entry points call this. */
	async refreshGit(conn?: IdeConn): Promise<void> {
		const resolved = this.resolveConn(conn);
		this.watchGit(resolved);
		const timer = this.gitTimers.get(resolved);
		if (timer !== undefined) {
			clearTimeout(timer);
			this.gitTimers.delete(resolved);
		}
		await this.loadGitSnapshot(resolved, true);
		await this.ensureGitExtras(resolved, true);
	}

	/** Load one connection's snapshot if absent or stale, registering its
	 * change watch. The returned shard is the published snapshot. */
	async ensureGitSnapshot(conn?: IdeConn): Promise<IdeGitShard> {
		const resolved = this.resolveConn(conn);
		this.watchGit(resolved);
		return this.loadGitSnapshot(resolved, false);
	}

	/**
	 * Load the side-channel queries of one shard (ignored paths, line counts
	 * and the reference aggregate). They never block the core snapshot:
	 * callers render core rows immediately and re-render when these arrive.
	 * A failure degrades that section to empty instead of failing the view,
	 * and an invalidation landing mid-flight voids the round and re-reads.
	 */
	async ensureGitExtras(conn?: IdeConn, force = false): Promise<void> {
		const resolved = this.resolveConn(conn);
		let shard = this.gitShard(resolved);
		if (shard.extrasPending) {
			if (!force) {
				try {
					await shard.extrasPending;
				} catch {
					// The routed loader already degraded failures to empty.
				}
				return;
			}
			try {
				await shard.extrasPending;
			} catch {
				// A failed stale round must not block the fresh load below.
			}
		}
		shard = this.gitShard(resolved);
		if (!force && shard.extrasLoaded && shard.extrasEpoch === shard.epoch) return;
		const scope = this.scopeOf(resolved);
		const safe = async <T>(load: () => Promise<T>, fallback: T): Promise<T> => {
			try {
				return await load();
			} catch {
				return fallback;
			}
		};
		for (;;) {
			shard = this.gitShard(resolved);
			const seen = shard.epoch;
			shard.extrasLoading = true;
			shard = this.publishGitShard(resolved, shard);
			const outcome: {
				ignored: string[];
				lineCounts: Record<string, LineCountEntry>;
				refs: RefsSummary | null;
			} = { ignored: [], lineCounts: {}, refs: null };
			const pending: Promise<void> = Promise.all([
				safe(() => listIgnored(scope.directory), []),
				safe(() => getLineCounts(scope.directory), []),
				safe(() => getRefsSummary(scope.directory), null as RefsSummary | null),
			])
				.then(([ignored, counts, refs]) => {
					outcome.ignored = Array.isArray(ignored) ? ignored : [];
					const map: Record<string, LineCountEntry> = {};
					for (const entry of counts) {
						if (entry && entry.path) map[entry.path] = entry;
					}
					outcome.lineCounts = map;
					outcome.refs = refs;
				})
				.catch(() => undefined);
			shard.extrasPending = pending;
			this.publishGitShard(resolved, shard);
			await pending;
			shard = this.gitShard(resolved);
			if (shard.extrasPending === pending) {
				shard.extrasPending = null;
				shard.extrasLoading = false;
			}
			if (shard.epoch !== seen) continue;
			shard.ignored = outcome.ignored;
			shard.lineCounts = outcome.lineCounts;
			shard.refs = outcome.refs;
			shard.extrasLoaded = true;
			shard.extrasEpoch = seen;
			this.publishGitShard(resolved, shard);
			return;
		}
	}

	/**
	 * Fetch discipline mirrors directory listings: one in-flight round per
	 * shard, non-forced callers join it, forced callers wait for it and
	 * re-read, and a round spanning an invalidate is discarded and re-read.
	 * Meta, counts, files and derived badges publish together from the
	 * same round; background rounds keep the previous rows visible.
	 */
	private async loadGitSnapshot(conn: IdeConn, force = false): Promise<IdeGitShard> {
		let shard = this.gitShard(conn);
		if (shard.loading) {
			if (!force || !shard.pending) {
				if (shard.pending) await shard.pending;
				return this.gitShard(conn);
			}
			try {
				await shard.pending;
			} catch {
				// A failed stale fetch must not block the fresh load below.
			}
			this.gitShard(conn);
		} else if (shard.loaded && shard.loadedEpoch === shard.epoch && !force) {
			return shard;
		}
		const scope = this.scopeOf(conn);
		for (;;) {
			shard = this.gitShard(conn);
			const seen = shard.epoch;
			shard.loading = true;
			shard.error = null;
			shard = this.publishGitShard(conn, shard);
			const outcome: {
				files: GitFile[] | null;
				nestedRoots: string[];
				meta: RepoMeta | null;
				counts: StatusCounts | null;
				metaError: string | null;
			} = { files: null, nestedRoots: [], meta: null, counts: null, metaError: null };
			const pending: Promise<void> = Promise.all([
				listFiles(scope.directory).then(
					(view) => {
						outcome.files = view.files;
						outcome.nestedRoots = view.nestedRoots;
					},
					() => {
						outcome.files = null;
						outcome.nestedRoots = [];
					},
				),
				getMeta(scope.directory).then(
					(row) => {
						outcome.meta = row;
					},
					(e) => {
						outcome.metaError = e instanceof Error ? e.message : String(e);
					},
				),
				getStatus(scope.directory).then(
					(row) => {
						outcome.counts = row;
					},
					() => {
						outcome.counts = null;
					},
				),
			]).then(() => undefined);
			shard.pending = pending;
			await pending;
			shard = this.gitShard(conn);
			if (shard.pending === pending) {
				shard.pending = null;
				shard.loading = false;
			}
			if (shard.epoch !== seen) continue;
			this.clearGitBadges(conn);
			if (outcome.files === null) {
				shard.meta = null;
				shard.counts = null;
				shard.files = null;
				shard.nestedRoots = [];
			} else {
				shard.meta = outcome.meta;
				shard.counts = outcome.counts;
				shard.files = outcome.files;
				shard.nestedRoots = outcome.nestedRoots;
				for (const file of outcome.files) {
					const level = badgeForFile(file);
					if (level) this.gitBadges.set(connKeyOf(conn, file.path), level);
				}
			}
			shard.error = outcome.metaError;
			shard.loaded = true;
			shard.loadedEpoch = seen;
			shard.version += 1;
			if (outcome.meta?.root) this.rootByConn.set(conn, outcome.meta.root);
			return this.publishGitShard(conn, shard);
		}
	}

	/**
	 * Load the history half of one shard (branches and the first commit
	 * page) when its epoch moved. Publishing resets the pagination window
	 * and clears the per-commit file cache; appends never reset it.
	 */
	async ensureGitHistory(conn?: IdeConn, force = false): Promise<IdeGitHistory> {
		const resolved = this.resolveConn(conn);
		this.watchGit(resolved);
		let shard = this.gitShard(resolved);
		let history = shard.history;
		if (history.pending) {
			if (!force) {
				await history.pending;
				return this.gitShard(resolved).history;
			}
			try {
				await history.pending;
			} catch {
				// A failed stale fetch must not block the fresh load below.
			}
			shard = this.gitShard(resolved);
			history = shard.history;
		}
		if (history.loaded && history.loadedEpoch === history.epoch && !force) return history;
		const scope = this.scopeOf(resolved);
		for (;;) {
			shard = this.gitShard(resolved);
			history = shard.history;
			const seen = history.epoch;
			history.loading = true;
			const outcome: { branches: BranchEntry[]; commits: CommitEntry[] } = {
				branches: [],
				commits: [],
			};
			const pending: Promise<void> = Promise.all([
				listBranches(scope.directory).then(
					(rows) => {
						outcome.branches = rows;
					},
					() => {
						outcome.branches = [];
					},
				),
				listCommits({ limit: GIT_COMMIT_PAGE }, scope.directory).then(
					(rows) => {
						outcome.commits = rows;
					},
					() => {
						outcome.commits = [];
					},
				),
			]).then(() => undefined);
			history.pending = pending;
			this.publishGitShard(resolved, shard);
			await pending;
			shard = this.gitShard(resolved);
			history = shard.history;
			if (history.pending === pending) {
				history.pending = null;
				history.loading = false;
			}
			if (history.epoch !== seen) continue;
			history.branches = outcome.branches;
			history.commits = outcome.commits;
			history.hasMore = outcome.commits.length >= GIT_COMMIT_PAGE;
			history.loaded = true;
			history.loadedEpoch = seen;
			history.filesByCommit = {};
			return this.publishGitShard(resolved, shard).history;
		}
	}

	/** Append the next commit page. Returns an error message on failure;
	 * an invalidation landing mid-append discards the page. */
	async loadMoreGitCommits(conn?: IdeConn): Promise<string | null> {
		const resolved = this.resolveConn(conn);
		let shard = this.gitShard(resolved);
		const history = shard.history;
		if (!history.loaded || history.loadingMore || !history.hasMore) return null;
		const seen = history.epoch;
		const offset = history.commits.length;
		history.loadingMore = true;
		this.publishGitShard(resolved, shard);
		try {
			const more = await listCommits(
				{ limit: GIT_COMMIT_PAGE, offset },
				this.scopeOf(resolved).directory,
			);
			shard = this.gitShard(resolved);
			if (shard.history.epoch === seen) {
				shard.history.commits = [...shard.history.commits, ...more];
				shard.history.hasMore = more.length >= GIT_COMMIT_PAGE;
			}
			return null;
		} catch (e) {
			return e instanceof Error ? e.message : String(e);
		} finally {
			shard = this.gitShard(resolved);
			shard.history.loadingMore = false;
			this.publishGitShard(resolved, shard);
		}
	}

	/** Files of one commit, cached in its connection shard. Commit ids are
	 * immutable, so a cached entry never needs epoch checks. Throws on
	 * fetch failure so callers can surface the error. */
	async gitCommitFiles(conn: IdeConn, commit: string): Promise<CommitFileEntry[]> {
		const resolved = this.resolveConn(conn);
		const cached = this.gitShard(resolved).history.filesByCommit[commit];
		if (cached) return cached;
		const rows = await getCommitFiles(commit, this.scopeOf(resolved).directory);
		const shard = this.gitShard(resolved);
		shard.history.filesByCommit = { ...shard.history.filesByCommit, [commit]: rows };
		this.publishGitShard(resolved, shard);
		return rows;
	}

	/** Record Monaco marker counts for one file. Zero counts clear the entry. */
	setProblems(conn: IdeConn | undefined, path: string, errors: number, warnings: number): void {
		const key = connKeyOf(this.resolveConn(conn), path);
		const cleanErrors = Number.isFinite(errors) ? Math.max(0, Math.floor(errors)) : 0;
		const cleanWarnings = Number.isFinite(warnings) ? Math.max(0, Math.floor(warnings)) : 0;
		if (cleanErrors === 0 && cleanWarnings === 0) {
			this.deleteProblemKey(key);
			return;
		}
		this.problems.set(key, { errors: cleanErrors, warnings: cleanWarnings });
	}

	/**
	 * Replace one file's diagnostic rows and derive its error/warning
	 * counts from them. An empty list clears both maps.
	 */
	setProblemEntries(conn: IdeConn | undefined, path: string, entries: ProblemEntry[]): void {
		const key = connKeyOf(this.resolveConn(conn), path);
		if (entries.length === 0) {
			this.deleteProblemKey(key);
			return;
		}
		this.problemEntries.set(key, entries);
		let errors = 0;
		let warnings = 0;
		for (const entry of entries) {
			if (entry.severity === 1) errors += 1;
			else if (entry.severity === 2) warnings += 1;
		}
		if (errors === 0 && warnings === 0) {
			this.problems.delete(key);
		} else {
			this.problems.set(key, { errors, warnings });
		}
	}

	/** Diagnostic rows for one file, if any were recorded. */
	problemEntriesFor(conn: IdeConn | undefined, path: string): ProblemEntry[] {
		return this.problemEntries.get(connKeyOf(this.resolveConn(conn), path)) ?? [];
	}

	/** Every recorded diagnostic row, sorted by path then position. */
	allProblems(): Array<{ conn: IdeConn; path: string; entry: ProblemEntry }> {
		const rows: Array<{ conn: IdeConn; path: string; entry: ProblemEntry }> = [];
		for (const [key, entries] of this.problemEntries) {
			const split = key.indexOf('\n');
			const conn = split >= 0 ? key.slice(0, split) : '';
			const path = split >= 0 ? key.slice(split + 1) : key;
			for (const entry of entries) rows.push({ conn, path, entry });
		}
		rows.sort(
			(a, b) =>
				a.path.localeCompare(b.path) ||
				a.entry.line - b.entry.line ||
				a.entry.col - b.entry.col ||
				a.entry.severity - b.entry.severity,
		);
		return rows;
	}

	private deleteProblemKey(key: string): void {
		this.problems.delete(key);
		this.problemEntries.delete(key);
	}

	/** Drop cached diagnostics for one file. */
	clearProblems(conn: IdeConn | undefined, path: string): void {
		this.deleteProblemKey(connKeyOf(this.resolveConn(conn), path));
	}

	/** Cached diagnostic counts for one file, if any. */
	problemSummary(conn: IdeConn | undefined, path: string): ProblemSummary | null {
		return this.problems.get(connKeyOf(this.resolveConn(conn), path)) ?? null;
	}

	private problemCountsFor(conn: IdeConn, path: string): ProblemSummary {
		return this.problems.get(connKeyOf(conn, path)) ?? { errors: 0, warnings: 0 };
	}

	/** Merged git plus diagnostics decoration for one file. */
	fileDecoration(conn: IdeConn | undefined, path: string): FileDecoration | null {
		const resolved = this.resolveConn(conn);
		const key = connKeyOf(resolved, path);
		const git = this.gitBadges.get(key) ?? null;
		const counts = this.problemCountsFor(resolved, path);
		return resolveFileDecoration({ git, errors: counts.errors, warnings: counts.warnings });
	}

	/** Merged decoration for a directory from changed descendants of one connection. */
	dirDecoration(conn: IdeConn | undefined, dirPath: string): FileDecoration | null {
		const resolved = this.resolveConn(conn);
		const base = connKeyOf(resolved, dirPath);
		const prefix = dirPath ? `${base}/` : base;
		const levels: GitBadgeLevel[] = [];
		let errors = 0;
		let warnings = 0;
		for (const [key, level] of this.gitBadges) {
			if (!key.startsWith(prefix)) continue;
			levels.push(level);
		}
		for (const [key, summary] of this.problems) {
			if (!key.startsWith(prefix)) continue;
			errors += summary.errors;
			warnings += summary.warnings;
		}
		return resolveDirDecoration({ git: aggregateDirBadges(levels), errors, warnings });
	}

	private retargetProblems(conn: IdeConn, from: string, to: string): void {
		const prefix = `${from}/`;
		const moved: Array<{ from: string; to: string; summary: ProblemSummary }> = [];
		for (const [key, summary] of this.problems) {
			const [keyConn = '', ...rest] = key.split('\n');
			if (keyConn !== conn) continue;
			const path = rest.join('\n');
			if (path === from) moved.push({ from: key, to: connKeyOf(conn, to), summary });
			else if (path.startsWith(prefix))
				moved.push({
					from: key,
					to: connKeyOf(conn, `${to}${path.slice(from.length)}`),
					summary,
				});
		}
		for (const entry of moved) this.problems.delete(entry.from);
		for (const entry of moved) this.problems.set(entry.to, entry.summary);
		const movedEntries: Array<{ from: string; to: string; entries: ProblemEntry[] }> = [];
		for (const [key, entries] of this.problemEntries) {
			const [keyConn = '', ...rest] = key.split('\n');
			if (keyConn !== conn) continue;
			const path = rest.join('\n');
			if (path === from) movedEntries.push({ from: key, to: connKeyOf(conn, to), entries });
			else if (path.startsWith(prefix))
				movedEntries.push({
					from: key,
					to: connKeyOf(conn, `${to}${path.slice(from.length)}`),
					entries,
				});
		}
		for (const entry of movedEntries) this.problemEntries.delete(entry.from);
		for (const entry of movedEntries) this.problemEntries.set(entry.to, entry.entries);
	}

	private dropProblemsForPath(conn: IdeConn, path: string): void {
		const base = connKeyOf(conn, path);
		const prefix = `${base}/`;
		const doomed: string[] = [];
		for (const key of this.problems.keys()) {
			if (key === base || key.startsWith(prefix)) doomed.push(key);
		}
		for (const key of this.problemEntries.keys()) {
			if ((key === base || key.startsWith(prefix)) && !doomed.includes(key)) doomed.push(key);
		}
		for (const key of doomed) this.deleteProblemKey(key);
	}
}

export const ide = new IdeStore();
