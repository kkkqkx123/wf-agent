<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import ContextMenu, { type ContextMenuItem } from '#lib/ui/components/ContextMenu.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import DropdownMenu, { type MenuItem } from '#lib/ui/components/DropdownMenu.svelte';
	import FloatingPanel from '#lib/ui/components/FloatingPanel.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { ide, type IdeLogDoc } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import {
		authorSlot,
		branchGroups,
		buildFileHistoryQuery,
		buildLogQuery,
		buildRefTree,
		committedByOther,
		DEFAULT_LOG_FILTERS,
		flattenRefTree,
		groupFilesByDir,
		hasActiveFilters,
		LOG_MAX_ROWS,
		LOG_PAGE_SIZE,
		matchesRevision,
		mergeCommitFiles,
		orderSelectedForBatch,
		parseLineRange,
		refBadges,
		relativeTimeText,
		splitRemoteBranch,
		type LogFilters,
		type RefBadge,
	} from '#lib/git/log';
	import {
		applyCommitPage,
		clickSelection,
		CommitDetailCache,
		emptyLogDoc,
		moveSelectionByKey,
		type LogDocData,
		type SelectionState,
	} from '#lib/git/log-state';
	import { CONFIRM_DANGERS, GUARDED_DANGERS, confirmTarget } from '#lib/git/parse';
	import {
		authorInitials,
		buildRebasePlan,
		compareRange,
		moveRebaseRow,
		REBASE_COMMANDS,
		selectedCommitRanges,
		serializeRebaseRows,
		type RebaseCommand,
		type RebasePlanRow,
	} from '#lib/git/log-tools';
	import { branchWebUrl, commitWebUrl, openWebUrl } from '#lib/git/links';
	import { gitPrefs } from '#lib/stores/git-prefs.svelte';
	import {
		getCommitFiles,
		getDiffRange,
		getRefsSummary,
		listCommits,
		type BranchEntry,
		type CommitEntry,
		type CommitFileEntry,
		type RefsSummary,
		type TagEntry,
	} from '#lib/services/git';
	import { diffFilesToText } from '#lib/types/diff';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { EMPTY_TREE_SHA, fileNameOf } from '#lib/ide/diff-tabs';
	import { toasts } from '#lib/stores/toast.svelte';
	import { currentLocale, t } from '#lib/i18n';

	interface ConfirmRequest {
		title: string;
		description: string;
		action: string;
		params: Record<string, string>;
		target: string;
		guarded: boolean;
		input: string;
	}

	interface InputDialog {
		kind: 'branch' | 'tag' | 'worktree' | 'reword';
		baseKind: 'commit' | 'branch';
		base: string;
		name: string;
		path: string;
		message: string;
		shortId: string;
	}

	interface FlatRefRow {
		depth: number;
		full: string;
		label: string;
		hasChildren: boolean;
		expanded: boolean;
		branch?: BranchEntry;
		tag?: TagEntry;
	}

	const EMPTY_DOC = emptyLogDoc();
	const detailCache = new CommitDetailCache(120);
	const seqByDoc: Record<string, number> = {};
	const detailSeqByDoc: Record<string, number> = {};
	const detailKeys: Record<string, string> = {};
	const docVersions: Record<string, number> = {};
	const docConns: Record<string, string> = {};
	const selectionAnchors = new Map<string, string | null>();
	const scrollByDoc: Record<string, number> = {};
	const filterTimers = new Map<string, ReturnType<typeof setTimeout>>();
	const FALLBACK_DANGER: Record<string, string> = {
		'commit.reword': 'history_rewrite',
		'commit.squash': 'history_rewrite',
		'commit.fixup': 'history_rewrite',
		'commit.drop': 'history_rewrite',
		'rebase.interactive': 'history_rewrite',
		'reset.soft': 'history_rewrite',
		'reset.mixed': 'history_rewrite',
		'reset.hard': 'destructive',
		'branch.delete': 'destructive',
		'branch.rebase': 'history_rewrite',
		'remote-branch.delete': 'destructive',
		'remote-branch.rebase': 'history_rewrite',
		'tag.delete': 'destructive',
		'tag.push': 'destructive',
		'commit.file-checkout': 'destructive',
		'commit.file-discard': 'history_rewrite',
		'worktree.remove': 'destructive',
	};

	let docs = $state<Record<string, LogDocData>>({});
	let filters = $state<Record<string, LogFilters>>({});
	let refsByConn = $state<Record<string, RefsSummary | null | undefined>>({});
	let refsLoading = $state<Record<string, boolean>>({});
	let collapsedGroups = $state<Record<string, boolean>>({});
	let collapsedDirs = $state<Record<string, boolean>>({});
	let refSearch = $state('');
	let leftWidth = $state(208);
	const COLUMN_PREFS_KEY = 'wf.ide.git.log.columns';
	function loadColumnPrefs(): { author: boolean; time: boolean } {
		try {
			const raw = localStorage.getItem(COLUMN_PREFS_KEY);
			if (raw) {
				const parsed = JSON.parse(raw) as { author?: unknown; time?: unknown };
				return { author: parsed.author !== false, time: parsed.time !== false };
			}
		} catch {
			// Fall back to showing every column.
		}
		return { author: true, time: true };
	}
	let visibleColumns = $state(loadColumnPrefs());
	let rebaseDialog = $state<{
		base: string;
		rows: RebasePlanRow[];
		message: string;
	} | null>(null);

	function toggleColumn(key: 'author' | 'time'): void {
		visibleColumns = { ...visibleColumns, [key]: !visibleColumns[key] };
		try {
			localStorage.setItem(COLUMN_PREFS_KEY, JSON.stringify(visibleColumns));
		} catch {
			// Column visibility still applies for this session.
		}
	}

	function columnMenuItems(): MenuItem[] {
		return [
			{
				id: 'author',
				label: t('domain.git.log.columnAuthor'),
				selected: visibleColumns.author,
				onselect: () => toggleColumn('author'),
			},
			{
				id: 'time',
				label: t('domain.git.log.columnTime'),
				selected: visibleColumns.time,
				onselect: () => toggleColumn('time'),
			},
		];
	}
	let maximizedHeight = $state(480);
	let fileTreeView = $state<boolean | null>(null);
	let listEl = $state<HTMLDivElement | undefined>();
	let previousFocus: HTMLElement | null = null;

	let confirmDialog = $state<ConfirmRequest | null>(null);
	let inputDialog = $state<InputDialog | null>(null);
	let branchMenu = $state<{
		x: number;
		y: number;
		branch: BranchEntry;
		items: ContextMenuItem[];
	} | null>(null);
	let tagMenu = $state<{ x: number; y: number; tag: TagEntry; items: ContextMenuItem[] } | null>(
		null,
	);
	let rowMenu = $state<{
		x: number;
		y: number;
		commit: CommitEntry;
		items: ContextMenuItem[];
	} | null>(null);
	let fileMenu = $state<{
		x: number;
		y: number;
		file: CommitFileEntry;
		commit: CommitEntry;
		items: ContextMenuItem[];
	} | null>(null);
	let refMenu = $state<{ x: number; y: number; badge: RefBadge; items: ContextMenuItem[] } | null>(
		null,
	);
	let badgePopover = $state<{ anchor: HTMLElement; badges: RefBadge[] } | null>(null);

	const activeDoc = $derived(
		ide.logDocs.find((doc) => doc.id === ide.logActiveId) ?? ide.logDocs[0],
	);
	const activeKind = $derived(activeDoc?.kind ?? 'main');

	function dataFor(id: string): LogDocData {
		return docs[id] ?? EMPTY_DOC;
	}

	function defaultFilters(): LogFilters {
		return {
			...DEFAULT_LOG_FILTERS,
			branchScope: gitPrefs.logAllBranches ? 'all' : 'local',
		};
	}

	function filtersFor(id: string): LogFilters {
		return filters[id] ?? defaultFilters();
	}

	function connFor(doc: IdeLogDoc): string {
		return doc.kind === 'main' ? ide.mainDir() : doc.conn;
	}

	function patchDoc(id: string, patch: Partial<LogDocData>): void {
		docs = { ...docs, [id]: { ...dataFor(id), ...patch } };
	}

	function patchFilters(id: string, patch: Partial<LogFilters>): void {
		filters = { ...filters, [id]: { ...filtersFor(id), ...patch } };
	}

	function invalidateRequests(id: string): void {
		seqByDoc[id] = (seqByDoc[id] ?? 0) + 1;
	}

	async function loadRefs(conn: string, force = false): Promise<void> {
		const key = conn;
		if (!force && (refsByConn[key] !== undefined || refsLoading[key])) return;
		refsLoading = { ...refsLoading, [key]: true };
		try {
			const summary = await getRefsSummary(conn || undefined);
			refsByConn = { ...refsByConn, [key]: summary };
		} catch {
			refsByConn = { ...refsByConn, [key]: null };
		} finally {
			refsLoading = { ...refsLoading, [key]: false };
		}
	}

	async function syncDetail(doc: IdeLogDoc, ids: string[]): Promise<void> {
		const conn = connFor(doc);
		const key = `${conn}\n${ids.join('\n')}`;
		if (detailKeys[doc.id] === key) return;
		detailKeys[doc.id] = key;
		const seq = (detailSeqByDoc[doc.id] ?? 0) + 1;
		detailSeqByDoc[doc.id] = seq;
		if (ids.length === 0) {
			patchDoc(doc.id, { detailFiles: [], detailLoading: false });
			return;
		}
		patchDoc(doc.id, { detailLoading: true });
		try {
			const collected = new Map<string, CommitFileEntry[]>();
			await Promise.all(
				ids.map(async (id) => {
					const cached = detailCache.get(conn, id);
					if (cached) {
						collected.set(id, cached);
						return;
					}
					const files = await getCommitFiles(id, conn || undefined);
					detailCache.set(conn, id, files);
					collected.set(id, files);
				}),
			);
			if (detailSeqByDoc[doc.id] !== seq) return;
			patchDoc(doc.id, {
				detailFiles: mergeCommitFiles(ids, collected),
				detailLoading: false,
			});
		} catch (e) {
			if (detailSeqByDoc[doc.id] !== seq) return;
			if (detailKeys[doc.id] === key) delete detailKeys[doc.id];
			patchDoc(doc.id, { detailLoading: false });
			toasts.error(t('domain.git.log.detailFailed'), e instanceof Error ? e.message : String(e));
		}
	}

	async function loadPage(doc: IdeLogDoc, append: boolean): Promise<void> {
		const before = dataFor(doc.id);
		if (append && (before.loading || before.loadingMore || !before.hasMore || before.reachedCap)) {
			return;
		}
		const seq = (seqByDoc[doc.id] ?? 0) + 1;
		seqByDoc[doc.id] = seq;
		const conn = connFor(doc);
		const offset = append ? before.commits.length : 0;
		patchDoc(doc.id, append ? { loadingMore: true, error: null } : { loading: true, error: null });
		try {
			let rows: CommitEntry[];
			if (doc.kind === 'file') {
				const range = parseLineRange(dataFor(doc.id).lineRange);
				rows = await listCommits(
					buildFileHistoryQuery(doc.path ?? '', offset, LOG_PAGE_SIZE, range?.start, range?.end),
					conn || undefined,
				);
			} else {
				rows = await listCommits(
					buildLogQuery(filtersFor(doc.id), offset, LOG_PAGE_SIZE, dataFor(doc.id).pin),
					conn || undefined,
				);
			}
			if (seqByDoc[doc.id] !== seq) return;
			const current = dataFor(doc.id);
			const next = applyCommitPage(current, rows, {
				append,
				pageSize: LOG_PAGE_SIZE,
				maxRows: LOG_MAX_ROWS,
			});
			let selected = next.selected;
			if (!append) {
				const revision = current.pin.trim();
				if (revision) {
					const hit = next.commits.find((commit) => matchesRevision(commit, revision));
					if (hit) selected = [hit.id];
				}
			}
			if (selected.length === 0 && next.commits[0]) selected = [next.commits[0].id];
			patchDoc(doc.id, {
				commits: next.commits,
				graphRows: next.graphRows,
				graphTail: next.graphTail,
				hasMore: next.hasMore,
				reachedCap: next.reachedCap,
				loading: false,
				loadingMore: false,
				selected,
			});
			if (!append) {
				selectionAnchors.set(doc.id, selected[0] ?? null);
				if (selected[0] && current.pin.trim()) {
					void scrollToCommit(selected[0]);
				}
			}
			void syncDetail(doc, selected);
		} catch (e) {
			if (seqByDoc[doc.id] !== seq) return;
			patchDoc(doc.id, {
				loading: false,
				loadingMore: false,
				error: e instanceof Error ? e.message : String(e),
			});
		}
	}

	async function reloadDoc(doc: IdeLogDoc): Promise<void> {
		cancelFilterTimer(doc.id);
		invalidateRequests(doc.id);
		invalidateDetail(doc);
		await loadPage(doc, false);
	}

	function invalidateDetail(doc: IdeLogDoc): void {
		delete detailKeys[doc.id];
		detailSeqByDoc[doc.id] = (detailSeqByDoc[doc.id] ?? 0) + 1;
	}

	function cancelFilterTimer(id: string): void {
		const timer = filterTimers.get(id);
		if (timer) clearTimeout(timer);
		filterTimers.delete(id);
	}

	function applyFilterChange(doc: IdeLogDoc, immediate = false): void {
		patchDoc(doc.id, { pin: '' });
		invalidateRequests(doc.id);
		cancelFilterTimer(doc.id);
		if (immediate) {
			void loadPage(doc, false);
			return;
		}
		const timer = setTimeout(() => {
			filterTimers.delete(doc.id);
			void loadPage(doc, false);
		}, 220);
		filterTimers.set(doc.id, timer);
	}

	function schedulePinReload(): void {
		const doc = activeDoc;
		if (!doc) return;
		cancelFilterTimer(doc.id);
		invalidateRequests(doc.id);
		void loadPage(doc, false);
	}

	function restoreScroll(id: string): void {
		if (typeof requestAnimationFrame === 'undefined') return;
		requestAnimationFrame(() => {
			if (listEl) listEl.scrollTop = scrollByDoc[id] ?? 0;
		});
	}

	function onListScroll(event: Event): void {
		const el = event.currentTarget as HTMLElement;
		const doc = activeDoc;
		if (!doc) return;
		scrollByDoc[doc.id] = el.scrollTop;
		const data = dataFor(doc.id);
		if (
			data.hasMore &&
			!data.loading &&
			!data.loadingMore &&
			!data.error &&
			el.scrollTop + el.clientHeight >= el.scrollHeight - 96
		) {
			void loadPage(doc, true);
		}
	}

	// Load whatever document becomes active and refresh when the connection
	// shard version moves (external commits, terminal actions).
	let activeKey = '';
	$effect(() => {
		const doc = activeDoc;
		if (!ide.logOpen || !doc) return;
		const conn = connFor(doc);
		const version = ide.gitVersion(conn);
		const key = `${doc.id}\n${conn}`;
		void loadRefs(conn);
		const prevConn = docConns[doc.id];
		if (prevConn !== conn) {
			docConns[doc.id] = conn;
			docVersions[doc.id] = version;
			activeKey = key;
			patchDoc(doc.id, { pin: '', error: null });
			void reloadDoc(doc);
			return;
		}
		if (key !== activeKey) {
			activeKey = key;
			restoreScroll(doc.id);
			if (docVersions[doc.id] !== version) {
				docVersions[doc.id] = version;
				void loadRefs(conn, true);
				void loadPage(doc, false);
			} else if (dataFor(doc.id).commits.length === 0) {
				void loadPage(doc, false);
			} else {
				void syncDetail(doc, dataFor(doc.id).selected);
			}
			return;
		}
		if (docVersions[doc.id] === version) return;
		docVersions[doc.id] = version;
		void loadRefs(conn, true);
		void loadPage(doc, false);
	});

	// External "open at commit" requests select the commit once it is loaded.
	$effect(() => {
		const target = ide.logTargetCommit;
		const doc = activeDoc;
		if (!target || !doc || doc.kind !== 'main') return;
		ide.consumeLogTarget();
		const data = dataFor(doc.id);
		const hit = data.commits.find((commit) => matchesRevision(commit, target));
		if (hit) {
			void focusCommit(doc, hit.id);
			return;
		}
		patchDoc(doc.id, { pin: target });
		void loadPage(doc, false).then(() => {
			const rows = dataFor(doc.id).commits;
			const found = rows.find((commit) => matchesRevision(commit, target));
			if (found) void scrollToCommit(found.id);
		});
	});

	$effect(() => {
		for (const doc of ide.logDocs) ide.watchGit(connFor(doc));
	});

	onMount(() => {
		function refreshMaximized(): void {
			if (typeof window === 'undefined') return;
			maximizedHeight = Math.min(640, Math.max(240, Math.round(window.innerHeight * 0.55)));
		}
		refreshMaximized();
		if (typeof window === 'undefined') return;
		window.addEventListener('resize', refreshMaximized);
		return () => window.removeEventListener('resize', refreshMaximized);
	});

	const activeData = $derived(activeDoc ? dataFor(activeDoc.id) : EMPTY_DOC);
	const activeFilters = $derived(activeDoc ? filtersFor(activeDoc.id) : defaultFilters());
	const activeConn = $derived(activeDoc ? connFor(activeDoc) : '');
	const activeRefs = $derived(activeDoc ? refsByConn[activeConn] : undefined);
	const activeMeta = $derived(activeDoc ? ide.gitMetaFor(activeConn) : undefined);
	const selectedCommits = $derived.by(() => {
		if (!activeDoc) return [] as CommitEntry[];
		const byId = new Map(activeData.commits.map((commit) => [commit.id, commit]));
		return activeData.selected.map((id) => byId.get(id)).filter((c): c is CommitEntry => !!c);
	});
	const selectedCommit = $derived(selectedCommits[selectedCommits.length - 1] ?? null);
	const selectedCount = $derived(activeData.selected.length);
	const detailFiles = $derived(activeData.detailFiles);
	const treeMode = $derived(fileTreeView ?? gitPrefs.commitTreeDefault);
	const fileGroups = $derived(groupFilesByDir(detailFiles));
	const anyFilter = $derived(hasActiveFilters(activeFilters));
	const meEmail = $derived((activeMeta?.userEmail ?? '').trim());
	const refGroups = $derived.by(() => {
		const groups = branchGroups(activeRefs ?? null);
		const needle = refSearch.trim().toLowerCase();
		const visible = <T extends { name: string }>(rows: T[]): T[] =>
			needle ? rows.filter((row) => row.name.toLowerCase().includes(needle)) : rows;
		const definitions: Array<{
			key: string;
			label: string;
			rows: BranchEntry[] | TagEntry[];
			kind: 'branch' | 'tag';
		}> = [
			{
				key: 'recent',
				label: t('domain.git.log.groupRecent'),
				rows: visible(groups.recent),
				kind: 'branch',
			},
			{
				key: 'local',
				label: t('domain.git.log.groupLocal'),
				rows: visible(groups.local),
				kind: 'branch',
			},
			{
				key: 'remote',
				label: t('domain.git.log.groupRemote'),
				rows: visible(groups.remote),
				kind: 'branch',
			},
			{
				key: 'tags',
				label: t('domain.git.log.groupTags'),
				rows: visible(groups.tags),
				kind: 'tag',
			},
		];
		return definitions.map((definition) => {
			const collapsed = new Set<string>();
			for (const [key, value] of Object.entries(collapsedDirs)) {
				if (value && key.startsWith(`${definition.key}:`)) {
					collapsed.add(key.slice(definition.key.length + 1));
				}
			}
			const tree = buildRefTree<BranchEntry | TagEntry>(
				definition.rows as Array<BranchEntry | TagEntry>,
			);
			const rows: FlatRefRow[] = flattenRefTree(tree, collapsed).map((row) => ({
				depth: row.depth,
				full: row.full,
				label: row.label,
				hasChildren: row.hasChildren,
				expanded: row.expanded,
				branch:
					definition.kind === 'branch' ? ((row.row as BranchEntry | null) ?? undefined) : undefined,
				tag: definition.kind === 'tag' ? ((row.row as TagEntry | null) ?? undefined) : undefined,
			}));
			return { ...definition, count: definition.rows.length, rows };
		});
	});

	const branchFilterOptions = $derived.by(() => {
		const refs = activeRefs;
		if (!refs) return [] as Array<{ name: string; remote: boolean; tag: boolean }>;
		return [
			...refs.branches.map((branch) => ({
				name: branch.name,
				remote: branch.remote,
				tag: false,
			})),
			...refs.tags.map((tag) => ({ name: tag.name, remote: false, tag: true })),
		];
	});

	const authorOptions = $derived.by(() => {
		const out: Array<{ value: string; label: string }> = [];
		if (meEmail) {
			const match = activeRefs?.recentAuthors.find(
				(author) => author.email.toLowerCase() === meEmail.toLowerCase(),
			);
			out.push({
				value: meEmail,
				label: match
					? `${t('domain.git.log.filterMe')} — ${match.name}`
					: `${t('domain.git.log.filterMe')} — ${meEmail}`,
			});
		}
		for (const author of activeRefs?.recentAuthors ?? []) {
			if (out.some((row) => row.value.toLowerCase() === author.email.toLowerCase())) continue;
			out.push({ value: author.email, label: `${author.name} <${author.email}>` });
		}
		return out;
	});

	const branchScopeItems = $derived.by((): MenuItem[] => [
		{
			id: 'all',
			label: t('domain.git.log.clearBranch'),
			selected: activeFilters.branchScope === 'all',
			onselect: () => setBranchScope('all'),
		},
		{
			id: 'local',
			label: t('domain.git.log.groupLocal'),
			selected: activeFilters.branchScope === 'local',
			onselect: () => setBranchScope('local'),
		},
		{
			id: 'remote',
			label: t('domain.git.log.groupRemote'),
			selected: activeFilters.branchScope === 'remote',
			onselect: () => setBranchScope('remote'),
		},
	]);

	const branchAddItems = $derived.by((): MenuItem[] => {
		const selected = activeFilters.branches;
		if (branchFilterOptions.length === 0) {
			return [{ id: 'empty', label: t('domain.git.log.refsUnavailable'), disabled: true }];
		}
		return branchFilterOptions.map((option) => ({
			id: `branch:${option.name}`,
			label: option.name,
			selected: selected.includes(option.name),
			onselect: () => toggleBranchFilter(option.name),
		}));
	});

	const authorAddItems = $derived.by((): MenuItem[] => {
		const selected = activeFilters.authors;
		if (authorOptions.length === 0) {
			return [{ id: 'empty', label: t('domain.git.log.noAuthors'), disabled: true }];
		}
		return authorOptions.map((option) => ({
			id: `author:${option.value}`,
			label: option.label,
			selected: selected.includes(option.value),
			onselect: () => toggleAuthorFilter(option.value),
		}));
	});

	function docTitle(doc: IdeLogDoc): string {
		if (doc.kind === 'main') return t('domain.git.log.mainTitle');
		return fileNameOf(doc.path ?? '');
	}

	function branchScopeLabel(): string {
		switch (activeFilters.branchScope) {
			case 'local':
				return t('domain.git.log.groupLocal');
			case 'remote':
				return t('domain.git.log.groupRemote');
			default:
				return t('domain.git.log.clearBranch');
		}
	}

	function setBranchScope(scope: LogFilters['branchScope']): void {
		const doc = activeDoc;
		if (!doc) return;
		patchFilters(doc.id, { branchScope: scope });
		applyFilterChange(doc);
	}

	function toggleBranchFilter(name: string): void {
		const doc = activeDoc;
		if (!doc) return;
		const current = filtersFor(doc.id).branches;
		const branches = current.includes(name)
			? current.filter((entry) => entry !== name)
			: [...current, name];
		patchFilters(doc.id, { branches });
		applyFilterChange(doc);
	}

	function toggleAuthorFilter(value: string): void {
		const doc = activeDoc;
		if (!doc) return;
		const current = filtersFor(doc.id).authors;
		const authors = current.includes(value)
			? current.filter((entry) => entry !== value)
			: [...current, value];
		patchFilters(doc.id, { authors });
		applyFilterChange(doc);
	}

	function clearFilters(): void {
		const doc = activeDoc;
		if (!doc) return;
		filters = {
			...filters,
			[doc.id]: { ...defaultFilters(), authors: [], branches: [] },
		};
		applyFilterChange(doc, true);
	}

	function toggleGroup(key: string): void {
		collapsedGroups = { ...collapsedGroups, [key]: !collapsedGroups[key] };
	}

	function toggleRefDir(groupKey: string, full: string): void {
		const key = `${groupKey}:${full}`;
		collapsedDirs = { ...collapsedDirs, [key]: !collapsedDirs[key] };
	}

	function toggleFileDir(dir: string): void {
		const key = `${activeDoc?.id ?? ''}\n${dir}`;
		collapsedDirs = { ...collapsedDirs, [key]: !collapsedDirs[key] };
	}

	function isFileDirCollapsed(dir: string): boolean {
		return collapsedDirs[`${activeDoc?.id ?? ''}\n${dir}`] === true;
	}

	function formatStatus(status: string): string {
		return status.slice(0, 1) || '?';
	}

	function absoluteLabel(timestamp: number): string {
		const seconds = timestamp > 1e12 ? Math.floor(timestamp / 1000) : timestamp;
		if (!seconds) return '';
		return new Date(seconds * 1000).toLocaleString();
	}

	function relativeLabel(timestamp: number): string {
		return relativeTimeText(timestamp, Date.now(), currentLocale());
	}

	function authorDotClass(email: string): string {
		switch (authorSlot(email)) {
			case 0:
				return 'bg-chart-1';
			case 1:
				return 'bg-chart-2';
			case 2:
				return 'bg-chart-3';
			case 3:
				return 'bg-chart-4';
			default:
				return 'bg-chart-5';
		}
	}

	function badgeTone(kind: RefBadge['kind']): 'neutral' | 'warning' | 'danger' {
		if (kind === 'head') return 'warning';
		if (kind === 'tag') return 'danger';
		return 'neutral';
	}

	async function copyText(value: string): Promise<void> {
		const ok = await copyPlainText(value);
		if (ok) toasts.success(t('common.copied'));
		else toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
	}

	async function scrollToCommit(id: string): Promise<void> {
		await Promise.resolve();
		const el = listEl?.querySelector<HTMLElement>(`[data-commit="${id}"]`);
		el?.scrollIntoView({ block: 'nearest' });
	}

	function setSelection(doc: IdeLogDoc, state: SelectionState): void {
		selectionAnchors.set(doc.id, state.anchor);
		patchDoc(doc.id, { selected: state.selected });
		void syncDetail(doc, state.selected);
	}

	function selectRow(doc: IdeLogDoc, commit: CommitEntry, event: MouseEvent): void {
		const data = dataFor(doc.id);
		const ids = data.commits.map((row) => row.id);
		const mode = event.shiftKey ? 'range' : event.metaKey || event.ctrlKey ? 'toggle' : 'single';
		const order = data.selected.filter((id) => ids.includes(id));
		const state = clickSelection(
			{ selected: order, anchor: selectionAnchors.get(doc.id) ?? order[0] ?? null },
			ids,
			commit.id,
			mode,
		);
		setSelection(doc, state);
		if (mode === 'single') void scrollToCommit(commit.id);
	}

	async function focusCommit(doc: IdeLogDoc, id: string): Promise<void> {
		const data = dataFor(doc.id);
		if (!data.commits.some((commit) => commit.id === id)) {
			await locateCommit(doc, id);
			return;
		}
		setSelection(doc, { selected: [id], anchor: id });
		void scrollToCommit(id);
	}

	async function locateCommit(doc: IdeLogDoc, id: string): Promise<void> {
		let data = dataFor(doc.id);
		if (data.commits.some((commit) => commit.id === id)) {
			await focusCommit(doc, id);
			return;
		}
		let guard = 0;
		while (data.hasMore && !data.reachedCap && data.commits.length < LOG_MAX_ROWS && guard < 60) {
			guard += 1;
			await loadPage(doc, true);
			data = dataFor(doc.id);
			if (data.error) break;
			if (data.commits.some((commit) => commit.id === id)) {
				await focusCommit(doc, id);
				return;
			}
		}
		patchDoc(doc.id, { pin: id });
		await loadPage(doc, false);
		const found = dataFor(doc.id).commits.find((commit) => commit.id === id);
		if (found) await focusCommit(doc, found.id);
	}

	function onListPointerDown(): void {
		const active = document.activeElement;
		if (active instanceof HTMLElement && active !== listEl) previousFocus = active;
	}

	function onListKeydown(event: KeyboardEvent): void {
		const doc = activeDoc;
		if (!doc) return;
		if (event.key === 'Escape') {
			event.preventDefault();
			(event.currentTarget as HTMLElement).blur();
			if (previousFocus?.isConnected) previousFocus.focus();
			return;
		}
		const data = dataFor(doc.id);
		if (event.key === 'Enter') {
			event.preventDefault();
			if (selectedCommit) void openCommitFirstFile(selectedCommit);
			return;
		}
		if (!['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(event.key)) {
			return;
		}
		event.preventDefault();
		const ids = data.commits.map((row) => row.id);
		if (event.shiftKey && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) {
			const anchor =
				selectionAnchors.get(doc.id) ?? data.selected[data.selected.length - 1] ?? ids[0];
			if (!anchor) return;
			const current = data.selected[data.selected.length - 1] ?? anchor;
			const index = ids.indexOf(current);
			const nextIndex =
				event.key === 'ArrowDown' ? Math.min(ids.length - 1, index + 1) : Math.max(0, index - 1);
			const target = ids[nextIndex];
			if (!target) return;
			const next = clickSelection({ selected: data.selected, anchor }, ids, target, 'range');
			setSelection(doc, { selected: next.selected, anchor });
			return;
		}
		const next = moveSelectionByKey(
			{
				selected: data.selected,
				anchor: selectionAnchors.get(doc.id) ?? null,
			},
			ids,
			event.key,
		);
		if (!next) return;
		setSelection(doc, next);
		const id = next.selected[0];
		if (id) void scrollToCommit(id);
	}

	function diffTargetFor(doc: IdeLogDoc, commit: CommitEntry, path: string) {
		return {
			path,
			base: {
				kind: 'commit' as const,
				commit: commit.id,
				parent: commit.parents[0] ?? EMPTY_TREE_SHA,
			},
			conn: connFor(doc) || undefined,
		};
	}

	async function openCommitFirstFile(commit: CommitEntry): Promise<void> {
		const doc = activeDoc;
		if (!doc) return;
		let files =
			selectedCount > 1 ? detailCache.get(connFor(doc), commit.id) : activeData.detailFiles;
		if (!files || files.length === 0) {
			files = detailCache.get(connFor(doc), commit.id);
		}
		if (!files) {
			try {
				files = await getCommitFiles(commit.id, connFor(doc) || undefined);
				detailCache.set(connFor(doc), commit.id, files);
			} catch {
				files = [];
			}
		}
		if (files.length === 0) return;
		ide.openDiff(diffTargetFor(doc, commit, files[0]!.path), { preview: true });
	}

	function resolveCommitForFile(path: string): CommitEntry | null {
		const doc = activeDoc;
		if (!doc) return null;
		const conn = connFor(doc);
		for (let i = selectedCommits.length - 1; i >= 0; i -= 1) {
			const candidate = selectedCommits[i]!;
			const files = detailCache.get(conn, candidate.id);
			if (files?.some((file) => file.path === path)) return candidate;
		}
		return selectedCommit;
	}

	function openFileDiff(commit: CommitEntry, path: string): void {
		const doc = activeDoc;
		if (!doc) return;
		const target = selectedCount > 1 ? (resolveCommitForFile(path) ?? commit) : commit;
		ide.openDiff(diffTargetFor(doc, target, path), { preview: true });
	}

	function primaryRemoteUrl(): string {
		const remotes = activeRefs?.remotes ?? [];
		return (
			remotes.find((remote) => remote.name === 'origin')?.url ??
			remotes.find((remote) => remote.name === 'upstream')?.url ??
			remotes[0]?.url ??
			''
		);
	}

	function commitWebLink(commit: CommitEntry): string | null {
		return commitWebUrl(primaryRemoteUrl(), commit.id, gitPrefs.forgeMappings);
	}

	function remoteUrlForBranch(branch: BranchEntry): string {
		const remotes = activeRefs?.remotes ?? [];
		const remoteName = branch.remote
			? (splitRemoteBranch(branch.name)?.remote ?? '')
			: branch.upstream
				? (splitRemoteBranch(branch.upstream)?.remote ?? '')
				: '';
		const match = remotes.find((remote) => remote.name === remoteName);
		return match?.url ?? primaryRemoteUrl();
	}

	function branchWebLink(branch: BranchEntry): string | null {
		const localName = branch.remote
			? (splitRemoteBranch(branch.name)?.branch ?? branch.name)
			: branch.name;
		return branchWebUrl(remoteUrlForBranch(branch), localName, gitPrefs.forgeMappings);
	}

	function tagWebLink(tag: TagEntry): string | null {
		return branchWebUrl(primaryRemoteUrl(), tag.name, gitPrefs.forgeMappings);
	}

	async function copyCommitPatch(commit: CommitEntry): Promise<void> {
		const doc = activeDoc;
		if (!doc) return;
		try {
			const rows = await getDiffRange(
				commit.parents[0] ?? EMPTY_TREE_SHA,
				commit.id,
				undefined,
				connFor(doc) || undefined,
			);
			const text = diffFilesToText(rows.map((file) => ({ title: file.path, file })));
			if (!text) {
				toasts.info(t('domain.git.log.emptyPatch'));
				return;
			}
			await copyText(text);
		} catch (e) {
			toasts.error(
				t('common.copyFailed'),
				e instanceof Error ? e.message : t('common.copyFailedDetail'),
			);
		}
	}

	async function performAction(
		action: string,
		params: Record<string, string>,
		confirm?: string,
	): Promise<void> {
		const doc = activeDoc;
		if (!doc) return;
		const directory = connFor(doc) || undefined;
		if (gitActions.busyFor(directory)) return;
		try {
			await gitActions.runGitAction({ action, params, directory, confirm });
			toasts.success(t('domain.git.actionSucceeded'));
		} catch (e) {
			toasts.error(t('domain.git.log.actionFailed'), e instanceof Error ? e.message : String(e));
		}
	}

	async function requestAction(
		action: string,
		params: Record<string, string>,
		labels?: { title?: string; description?: string },
	): Promise<void> {
		const doc = activeDoc;
		if (!doc) return;
		const directory = connFor(doc) || undefined;
		if (gitActions.busyFor(directory)) return;
		let spec = gitActions.specFor(action, directory);
		if (!spec) {
			try {
				spec = (await gitActions.ensureRegistry(directory)).find((entry) => entry.id === action);
			} catch {
				spec = undefined;
			}
		}
		const danger = spec?.danger ?? FALLBACK_DANGER[action] ?? '';
		const needsConfirm = spec
			? spec.needsConfirm || CONFIRM_DANGERS.has(spec.danger)
			: CONFIRM_DANGERS.has(danger);
		if (needsConfirm) {
			const target = confirmTarget(action, params);
			confirmDialog = {
				title: labels?.title ?? t('domain.git.log.confirmTitle'),
				description: labels?.description ?? t('domain.git.log.confirmDesc', { action, target }),
				action,
				params,
				target,
				guarded: GUARDED_DANGERS.has(danger),
				input: '',
			};
			return;
		}
		await performAction(action, params);
	}

	async function confirmPendingAction(): Promise<void> {
		const request = confirmDialog;
		if (!request) return;
		if (request.guarded && request.input.trim() !== request.target) return;
		confirmDialog = null;
		await performAction(
			request.action,
			request.params,
			request.guarded ? request.target : undefined,
		);
	}

	function openBranchDialog(baseKind: 'commit' | 'branch', base: string, shortId = ''): void {
		inputDialog = {
			kind: 'branch',
			baseKind,
			base,
			name: '',
			path: '',
			message: '',
			shortId,
		};
	}

	function openTagDialog(commit: CommitEntry): void {
		inputDialog = {
			kind: 'tag',
			baseKind: 'commit',
			base: commit.id,
			name: `tag-${commit.shortId}`,
			path: '',
			message: '',
			shortId: commit.shortId,
		};
	}

	function openRewordDialog(commit: CommitEntry): void {
		inputDialog = {
			kind: 'reword',
			baseKind: 'commit',
			base: commit.id,
			name: '',
			path: '',
			message: commit.body ? `${commit.subject}\n\n${commit.body}` : commit.subject,
			shortId: commit.shortId,
		};
	}

	function openWorktreeDialog(branch: string): void {
		const doc = activeDoc;
		const root = doc ? (ide.gitMetaFor(connFor(doc))?.root ?? ide.rootFor(connFor(doc))) : '';
		inputDialog = {
			kind: 'worktree',
			baseKind: 'branch',
			base: branch,
			name: '',
			path: root ? `${root}-${branch}` : '',
			message: '',
			shortId: '',
		};
	}

	async function confirmInputDialog(): Promise<void> {
		const dialog = inputDialog;
		if (!dialog) return;
		if (dialog.kind === 'branch') {
			const name = dialog.name.trim();
			if (!name) return;
			inputDialog = null;
			const params: Record<string, string> = { branch: name };
			if (dialog.baseKind === 'commit') {
				params.commit = dialog.base;
				await performAction('commit.to-branch', params);
			} else {
				params.base = dialog.base;
				await performAction('branch.create', params);
			}
			return;
		}
		if (dialog.kind === 'tag') {
			const name = dialog.name.trim();
			if (!name) return;
			inputDialog = null;
			await performAction('commit.to-tag', { commit: dialog.base, tag: name });
			return;
		}
		if (dialog.kind === 'worktree') {
			const path = dialog.path.trim();
			if (!path) return;
			inputDialog = null;
			await performAction('worktree.add', { path, branch: dialog.base });
			return;
		}
		const message = dialog.message.trim();
		if (!message) return;
		inputDialog = null;
		await requestAction('commit.reword', { commit: dialog.base, message });
	}

	function checkoutBranch(branch: BranchEntry): void {
		if (branch.remote) {
			const parts = splitRemoteBranch(branch.name);
			if (!parts) return;
			void requestAction('remote-branch.checkout', {
				remote: parts.remote,
				branch: parts.branch,
			});
			return;
		}
		void requestAction('branch.checkout', { branch: branch.name });
	}

	function checkoutTag(tag: TagEntry): void {
		void requestAction('tag.checkout', { tag: tag.name });
	}

	function checkoutRef(badge: RefBadge): void {
		const name = badge.kind === 'head' ? badge.label.replace(/^HEAD -> /, '') : badge.label;
		if (badge.kind === 'head') {
			if (name && name !== 'HEAD') void requestAction('branch.checkout', { branch: name });
			return;
		}
		if (badge.kind === 'local') {
			void requestAction('branch.checkout', { branch: name });
			return;
		}
		if (badge.kind === 'remote') {
			const parts = splitRemoteBranch(name);
			if (parts) {
				void requestAction('remote-branch.checkout', {
					remote: parts.remote,
					branch: parts.branch,
				});
			}
			return;
		}
		void requestAction('tag.checkout', { tag: name });
	}

	function refName(badge: RefBadge): string {
		return badge.kind === 'head' ? badge.label.replace(/^HEAD -> /, '') : badge.label;
	}

	function openRefMenu(event: MouseEvent, badge: RefBadge): void {
		event.preventDefault();
		badgePopover = null;
		const items: ContextMenuItem[] = [
			{ id: 'checkout', label: t('domain.git.view.checkout') },
			{ id: 'copy', label: t('domain.git.log.copyRef', { name: refName(badge) }) },
		];
		refMenu = { x: event.clientX, y: event.clientY, badge, items };
	}

	function runRefMenuAction(id: string): void {
		const menu = refMenu;
		refMenu = null;
		if (!menu) return;
		if (id === 'checkout') checkoutRef(menu.badge);
		else if (id === 'copy') void copyText(refName(menu.badge));
	}

	function commitMenuItems(commit: CommitEntry): MenuItem[] {
		const items: MenuItem[] = [];
		const webUrl = commitWebLink(commit);
		if (webUrl) {
			items.push({
				id: 'open-web',
				label: t('domain.git.log.openWeb'),
				onselect: () => openWebUrl(webUrl),
			});
			items.push({
				id: 'copy-web',
				label: t('domain.git.log.copyWeb'),
				onselect: () => void copyText(webUrl),
			});
		}
		const branch = commit.refs.localBranches[0];
		items.push({
			id: 'checkout',
			label: t('domain.git.log.checkoutCommit'),
			disabled: !branch,
			onselect: () => {
				if (branch) void requestAction('branch.checkout', { branch });
			},
		});
		items.push({
			id: 'new-branch',
			label: t('domain.git.log.branchFromCommit'),
			onselect: () => openBranchDialog('commit', commit.id, commit.shortId),
		});
		items.push({
			id: 'tag',
			label: t('domain.git.log.tagCommit'),
			onselect: () => openTagDialog(commit),
		});
		items.push({
			id: 'cherry-pick',
			label: t('domain.git.log.cherryPick'),
			onselect: () => void requestAction('commit.cherry-pick', { commit: commit.id }),
		});
		items.push({
			id: 'revert',
			label: t('domain.git.log.revert'),
			danger: true,
			onselect: () => void requestAction('commit.revert', { commit: commit.id }),
		});
		items.push({
			id: 'reword',
			label: t('domain.git.log.reword'),
			onselect: () => openRewordDialog(commit),
		});
		items.push({
			id: 'view-all',
			label: t('page.ide.viewCommitChanges'),
			onselect: () => openCommitCombined(commit),
		});
		items.push({
			id: 'compare-head',
			label: t('domain.git.log.compareWithHead'),
			disabled: !activeMeta?.head || commit.id === activeMeta?.head,
			onselect: () => {
				const head = activeMeta?.head;
				if (head) {
					ide.openCombinedDiff({ kind: 'range', from: commit.id, to: head }, { conn: activeConn });
				}
			},
		});
		items.push({
			id: 'interactive-rebase',
			label: t('domain.git.log.interactiveRebase'),
			onselect: () => openRebaseDialog(commit),
		});
		const headId = activeMeta?.head ?? '';
		items.push({
			id: 'squash',
			label: t('domain.git.log.squash'),
			disabled: !headId || commit.id !== headId,
			onselect: () => {
				const parent = commit.parents[0];
				if (parent) void requestAction('commit.squash', { base: parent });
			},
		});
		items.push({
			id: 'fixup',
			label: t('domain.git.log.fixup'),
			disabled: commit.parents.length === 0,
			onselect: () => void requestAction('commit.fixup', { commit: commit.id }),
		});
		items.push({
			id: 'drop',
			label: t('domain.git.log.drop'),
			danger: true,
			onselect: () => void requestAction('commit.drop', { commit: commit.id }),
		});
		for (const [id, labelKey] of [
			['reset.soft', 'domain.git.log.resetSoft'],
			['reset.mixed', 'domain.git.log.resetMixed'],
			['reset.hard', 'domain.git.log.resetHard'],
		] as const) {
			items.push({
				id,
				label: t(labelKey),
				danger: id === 'reset.hard',
				onselect: () => void requestAction(id, { commit: commit.id }),
			});
		}
		items.push({
			id: 'copy-hash',
			label: t('domain.git.log.copyHash'),
			onselect: () => void copyText(commit.id),
		});
		items.push({
			id: 'copy-patch',
			label: t('domain.git.log.copyPatch'),
			onselect: () => void copyCommitPatch(commit),
		});
		return items;
	}

	function toContextItems(items: MenuItem[]): ContextMenuItem[] {
		return items.map((item) => ({
			id: item.id,
			label: item.label,
			disabled: item.disabled,
			danger: item.danger,
		}));
	}

	function openRowMenu(event: MouseEvent, commit: CommitEntry): void {
		event.preventDefault();
		rowMenu = {
			x: event.clientX,
			y: event.clientY,
			commit,
			items: toContextItems(commitMenuItems(commit)),
		};
	}

	function runRowMenuAction(id: string): void {
		const menu = rowMenu;
		rowMenu = null;
		if (!menu) return;
		const item = commitMenuItems(menu.commit).find((entry) => entry.id === id);
		item?.onselect?.();
	}

	function fileMenuItems(): ContextMenuItem[] {
		return [
			{ id: 'diff', label: t('page.ide.viewDiff') },
			{
				id: 'checkout',
				label: t('domain.git.log.commitFileCheckout'),
				danger: true,
			},
			{
				id: 'discard',
				label: t('domain.git.log.commitFileDiscard'),
				danger: true,
			},
			{ id: 'copy-path', label: t('page.ide.copyPath') },
		];
	}

	function openFileMenu(event: MouseEvent, file: CommitFileEntry, commit: CommitEntry): void {
		event.preventDefault();
		const target = selectedCount > 1 ? (resolveCommitForFile(file.path) ?? commit) : commit;
		fileMenu = {
			x: event.clientX,
			y: event.clientY,
			file,
			commit: target,
			items: fileMenuItems(),
		};
	}

	function runFileMenuAction(id: string): void {
		const menu = fileMenu;
		fileMenu = null;
		if (!menu) return;
		if (id === 'diff') openFileDiff(menu.commit, menu.file.path);
		else if (id === 'checkout') {
			void requestAction('commit.file-checkout', {
				commit: menu.commit.id,
				path: menu.file.path,
			});
		} else if (id === 'discard') {
			void requestAction('commit.file-discard', {
				commit: menu.commit.id,
				path: menu.file.path,
			});
		} else if (id === 'copy-path') void copyText(menu.file.path);
	}

	function openBranchMenu(event: MouseEvent, branch: BranchEntry): void {
		event.preventDefault();
		const items: ContextMenuItem[] = [
			{ id: 'checkout', label: t('domain.git.view.checkout') },
			{ id: 'create', label: t('domain.git.view.createFrom') },
			{ id: 'merge', label: t('domain.git.view.mergeIntoCurrent') },
			{ id: 'rebase', label: t('domain.git.view.rebaseOnto') },
		];
		if (!branch.remote) {
			items.push({ id: 'worktree', label: t('domain.git.view.worktreeCheckout') });
		}
		if (activeMeta?.head && branch.commit !== activeMeta.head) {
			items.push({ id: 'compare-head', label: t('domain.git.log.compareWithHead') });
		}
		items.push({ id: 'delete', label: t('domain.git.view.deleteBranch'), danger: true });
		if (branchWebLink(branch)) {
			items.push({ id: 'open-web', label: t('domain.git.view.openWeb') });
			items.push({ id: 'copy-web', label: t('domain.git.view.copyWeb') });
		}
		branchMenu = { x: event.clientX, y: event.clientY, branch, items };
	}

	function runBranchMenuAction(id: string): void {
		const menu = branchMenu;
		branchMenu = null;
		if (!menu) return;
		const branch = menu.branch;
		const web = branchWebLink(branch);
		if (id === 'checkout') checkoutBranch(branch);
		else if (id === 'create') openBranchDialog('branch', branch.name);
		else if (id === 'compare-head') {
			const head = activeMeta?.head;
			if (head) {
				ide.openCombinedDiff(
					{ kind: 'range', from: branch.commit, to: head },
					{ conn: activeConn },
				);
			}
		} else if (id === 'merge') {
			if (branch.remote) {
				const parts = splitRemoteBranch(branch.name);
				if (parts) {
					void requestAction('remote-branch.merge', {
						remote: parts.remote,
						branch: parts.branch,
					});
				}
			} else {
				void requestAction('branch.merge', { branch: branch.name });
			}
		} else if (id === 'rebase') {
			if (branch.remote) {
				const parts = splitRemoteBranch(branch.name);
				if (parts) {
					void requestAction(
						'remote-branch.rebase',
						{ remote: parts.remote, branch: parts.branch },
						{
							title: t('domain.git.view.branchRebaseTitle'),
							description: t('domain.git.view.branchRebaseDesc', {
								branch: branch.name,
							}),
						},
					);
				}
			} else {
				void requestAction(
					'branch.rebase',
					{ onto: branch.name },
					{
						title: t('domain.git.view.branchRebaseTitle'),
						description: t('domain.git.view.branchRebaseDesc', { branch: branch.name }),
					},
				);
			}
		} else if (id === 'delete') {
			if (branch.remote) {
				const parts = splitRemoteBranch(branch.name);
				if (parts) {
					void requestAction('remote-branch.delete', {
						remote: parts.remote,
						branch: parts.branch,
					});
				}
			} else {
				void requestAction(
					'branch.delete',
					{ branch: branch.name },
					{
						title: t('domain.git.view.branchDeleteTitle'),
						description: t('domain.git.view.branchDeleteDesc', { branch: branch.name }),
					},
				);
			}
		} else if (id === 'worktree') openWorktreeDialog(branch.name);
		else if (id === 'open-web' && web) openWebUrl(web);
		else if (id === 'copy-web' && web) void copyText(web);
	}

	function openTagMenu(event: MouseEvent, tag: TagEntry): void {
		event.preventDefault();
		const items: ContextMenuItem[] = [
			{ id: 'checkout', label: t('domain.git.view.checkout') },
			{ id: 'delete', label: t('domain.git.tagDelete'), danger: true },
		];
		if (tagWebLink(tag)) {
			items.push({ id: 'open-web', label: t('domain.git.view.openWeb') });
			items.push({ id: 'copy-web', label: t('domain.git.view.copyWeb') });
		}
		tagMenu = { x: event.clientX, y: event.clientY, tag, items };
	}

	function runTagMenuAction(id: string): void {
		const menu = tagMenu;
		tagMenu = null;
		if (!menu) return;
		const tag = menu.tag;
		const web = tagWebLink(tag);
		if (id === 'checkout') checkoutTag(tag);
		else if (id === 'delete') {
			void requestAction(
				'tag.delete',
				{ tag: tag.name },
				{
					title: t('domain.git.tagDeleteTitle'),
					description: t('domain.git.tagDeleteDesc', { tag: tag.name }),
				},
			);
		} else if (id === 'open-web' && web) openWebUrl(web);
		else if (id === 'copy-web' && web) void copyText(web);
	}

	function compareSelected(): void {
		const doc = activeDoc;
		if (!doc) return;
		const data = dataFor(doc.id);
		const range = compareRange(data.selected, data.commits);
		if (!range) {
			toasts.error(t('domain.git.log.compareNeedsTwo'));
			return;
		}
		ide.openCombinedDiff({ kind: 'range', from: range.from, to: range.to }, { conn: activeConn });
	}

	function openSelectedDiff(): void {
		const doc = activeDoc;
		if (!doc) return;
		const data = dataFor(doc.id);
		const ranges = selectedCommitRanges(data.selected, data.commits);
		if (ranges.length === 0) return;
		ide.openCombinedDiff({ kind: 'commits', commits: ranges }, { conn: activeConn });
	}

	function openCommitCombined(commit: CommitEntry): void {
		ide.openCombinedDiff(
			{
				kind: 'commit',
				commit: commit.id,
				parent: commit.parents[0] ?? EMPTY_TREE_SHA,
			},
			{ conn: activeConn },
		);
	}

	function openRebaseDialog(commit?: CommitEntry): void {
		const doc = activeDoc;
		if (!doc) return;
		const data = dataFor(doc.id);
		const selected = commit?.id ?? selectedCommit?.id ?? null;
		const plan = buildRebasePlan(data.commits, selected);
		if (!plan) {
			toasts.error(t('domain.git.emptySelection'));
			return;
		}
		rebaseDialog = { base: plan.base, rows: plan.rows, message: '' };
	}

	function moveRebaseRowBy(commit: string, delta: number): void {
		if (!rebaseDialog) return;
		rebaseDialog = {
			...rebaseDialog,
			rows: moveRebaseRow(rebaseDialog.rows, commit, delta),
		};
	}

	function setRebaseCommand(commit: string, command: RebaseCommand): void {
		if (!rebaseDialog) return;
		rebaseDialog = {
			...rebaseDialog,
			rows: rebaseDialog.rows.map((row) =>
				row.commit === commit ? { ...row, command } : row,
			),
		};
	}

	function submitRebase(): void {
		const dialog = rebaseDialog;
		if (!dialog || dialog.rows.length === 0 || !dialog.base.trim()) return;
		const rewords = dialog.rows.filter((row) => row.command === 'reword').length;
		const message = rewords === 1 ? dialog.message.trim() : '';
		rebaseDialog = null;
		void requestAction('rebase.interactive', {
			base: dialog.base.trim(),
			todo: serializeRebaseRows(dialog.rows),
			message,
		});
	}

	function batchAction(kind: 'cherry-pick' | 'revert'): void {
		const doc = activeDoc;
		if (!doc) return;
		const data = dataFor(doc.id);
		const ordered = orderSelectedForBatch(
			data.selected,
			data.commits.map((commit) => commit.id),
			kind,
		);
		if (ordered.length === 0) return;
		const action = kind === 'cherry-pick' ? 'commit.cherry-pick-batch' : 'commit.revert-batch';
		void requestAction(action, { commits: ordered.join(',') });
	}

	function onPinInput(value: string): void {
		const doc = activeDoc;
		if (!doc) return;
		patchDoc(doc.id, { pin: value });
	}

	function onLineRangeInput(value: string): void {
		const doc = activeDoc;
		if (!doc) return;
		patchDoc(doc.id, { lineRange: value });
	}

	function reloadFileHistory(): void {
		const doc = activeDoc;
		if (!doc) return;
		const raw = dataFor(doc.id).lineRange.trim();
		if (raw && !parseLineRange(raw)) {
			patchDoc(doc.id, { error: t('domain.git.log.invalidLineRange') });
			return;
		}
		patchDoc(doc.id, { error: null });
		schedulePinReload();
	}

	function resizeLeftBy(delta: number): void {
		leftWidth = Math.min(360, Math.max(140, leftWidth + delta));
	}

	function resizeBy(delta: number): void {
		ide.setLogHeight(ide.logHeight + delta);
	}

	function fileSubtitle(commit: CommitEntry): string {
		return `${commit.author} <${commit.email}> · ${absoluteLabel(commit.authorTimestamp)}`;
	}

	function openBadgePopover(event: MouseEvent, badges: RefBadge[]): void {
		event.stopPropagation();
		badgePopover = {
			anchor: event.currentTarget as HTMLElement,
			badges,
		};
	}

	function onBadgeClick(event: MouseEvent, badge: RefBadge): void {
		event.stopPropagation();
		void copyText(refName(badge));
	}

	let height = $derived(ide.logMaximized ? maximizedHeight : ide.logHeight);
</script>

<div class="flex min-h-0 flex-col bg-card">
	<div class="flex min-h-0 items-center gap-1 border-b border-border px-2 py-1">
		<div class="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
			{#each ide.logDocs as doc (doc.id)}
				{@const active = doc.id === ide.logActiveId}
				<div
					class="group flex min-w-0 shrink-0 items-center gap-0.5 rounded-md px-1.5 py-0.5 text-caption {active
						? 'bg-[hsl(var(--state-selected))] text-foreground'
						: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
				>
					<button
						type="button"
						class="flex min-w-0 cursor-pointer items-center gap-1"
						title={doc.kind === 'file' ? doc.path : t('domain.git.log.mainTitle')}
						onclick={() => ide.setLogActive(doc.id)}
					>
						<Icon
							name={doc.kind === 'main' ? 'git-commit' : 'history'}
							size="xs"
							class="shrink-0"
						/>
						<span class="max-w-40 truncate">{docTitle(doc)}</span>
					</button>
					{#if doc.kind === 'file'}
						<button
							type="button"
							class="cursor-pointer rounded p-0.5 transition-opacity hover:text-foreground {active
								? 'opacity-100'
								: 'opacity-0 group-hover:opacity-100'}"
							aria-label={t('common.close')}
							title={t('common.close')}
							onclick={() => ide.closeLogDoc(doc.id)}
						>
							<Icon name="x" size="xs" />
						</button>
					{/if}
				</div>
			{/each}
		</div>
		<DropdownMenu
			items={columnMenuItems()}
			label={t('domain.git.log.columns')}
			width="10rem"
		/>
		<ResizeHandle
			label={t('page.ide.resizeLogPanel')}
			step={24}
			disabled={ide.logMaximized}
			class="h-5 w-5 shrink-0 text-muted-foreground hover:text-foreground"
			pillClass="h-3 w-1 rounded-full bg-border"
			onResize={resizeBy}
			onReset={() => ide.resetLogHeight()}
		/>
		<IconButton
			icon="refresh"
			label={t('common.refresh')}
			compact
			variant="ghost"
			onclick={() => activeDoc && void reloadDoc(activeDoc)}
		/>
		<IconButton
			icon={ide.logMaximized ? 'chevron-down' : 'chevron-up'}
			label={ide.logMaximized ? t('page.ide.restoreLogPanel') : t('page.ide.maximizeLogPanel')}
			compact
			variant="ghost"
			onclick={() => ide.setLogMaximized(!ide.logMaximized)}
		/>
		<IconButton
			icon="x"
			label={t('page.ide.closeLogPanel')}
			compact
			variant="ghost"
			onclick={() => ide.setLogOpen(false)}
		/>
	</div>

	<div class="flex min-h-0 overflow-hidden" style="height: {height}px">
		{#if activeKind === 'main'}
			<aside
				class="flex shrink-0 flex-col overflow-hidden border-r border-border"
				style="width: {leftWidth}px"
				aria-label={t('domain.git.log.refPanel')}
			>
				<div class="border-b border-border p-1">
					<Input
						size="sm"
						value={refSearch}
						placeholder={t('domain.git.log.refSearch')}
						aria-label={t('domain.git.log.refSearch')}
						oninput={(event) => (refSearch = (event.currentTarget as HTMLInputElement).value)}
					/>
				</div>
				<div class="min-h-0 flex-1 overflow-y-auto p-1">
					{#if activeRefs === undefined}
						<p class="px-1 py-1 text-micro text-muted-foreground">{t('common.loading')}</p>
					{:else if activeRefs === null}
						<p class="px-1 py-1 text-micro text-muted-foreground">
							{t('domain.git.log.refsUnavailable')}
						</p>
					{:else}
						{#each refGroups as group (group.key)}
							{#if group.count > 0}
								<div class="mb-1">
									<button
										type="button"
										class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro uppercase tracking-wide text-muted-foreground hover:bg-[hsl(var(--state-hover))]"
										aria-expanded={!collapsedGroups[group.key]}
										onclick={() => toggleGroup(group.key)}
									>
										<Icon
											name={collapsedGroups[group.key] ? 'chevron-right' : 'chevron-down'}
											size="xs"
										/>
										<span>{group.label}</span>
										<span class="ml-auto tabular-nums">{group.count}</span>
									</button>
									{#if !collapsedGroups[group.key]}
										{#each group.rows as row (row.full)}
											<div
												class="flex items-center gap-0.5 rounded pr-1 text-caption hover:bg-[hsl(var(--state-hover))]"
												style="padding-left: {4 + row.depth * 12}px"
											>
												{#if row.hasChildren}
													<button
														type="button"
														class="cursor-pointer rounded p-0.5 text-muted-foreground hover:text-foreground"
														aria-label={t('domain.git.log.toggleRefDir')}
														onclick={() => toggleRefDir(group.key, row.full)}
													>
														<Icon
															name={row.expanded ? 'chevron-down' : 'chevron-right'}
															size="xs"
														/>
													</button>
												{:else}
													<span class="w-3 shrink-0"></span>
												{/if}
												{#if row.branch}
													{@const branch = row.branch}
													{@const filtered =
														activeFilters.branches.length === 1 &&
														activeFilters.branches[0] === branch.name}
													<button
														type="button"
														class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left {filtered
															? 'bg-[hsl(var(--state-selected))] font-medium'
															: ''}"
														title={branch.upstream ?? branch.subject}
														onclick={() => toggleBranchFilter(branch.name)}
														ondblclick={() => checkoutBranch(branch)}
														oncontextmenu={(event) => openBranchMenu(event, branch)}
													>
														<Icon
															name="git-branch"
															size="xs"
															class="shrink-0 text-muted-foreground"
														/>
														<span class="min-w-0 flex-1 truncate">{branch.name}</span>
														{#if branch.current}
															<span class="text-warning">*</span>
														{/if}
														{#if branch.ahead > 0 || branch.behind > 0}
															<span class="text-micro tabular-nums text-muted-foreground"
																>{#if branch.ahead > 0}↑{branch.ahead}{/if}{#if branch.behind > 0}↓{branch.behind}{/if}</span
															>
														{/if}
													</button>
												{:else if row.tag}
													{@const tag = row.tag}
													<button
														type="button"
														class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left {activeFilters
															.branches.length === 1 && activeFilters.branches[0] === tag.name
															? 'bg-[hsl(var(--state-selected))] font-medium'
															: ''}"
														onclick={() => toggleBranchFilter(tag.name)}
														ondblclick={() => checkoutTag(tag)}
														oncontextmenu={(event) => openTagMenu(event, tag)}
													>
														<Icon name="hash" size="xs" class="shrink-0 text-muted-foreground" />
														<span class="min-w-0 flex-1 truncate">{tag.name}</span>
													</button>
												{:else}
													<span
														class="flex min-w-0 flex-1 items-center gap-1 px-1 py-0.5 text-left text-micro text-muted-foreground"
													>
														<Icon name="folder" size="xs" class="shrink-0" />
														<span class="min-w-0 flex-1 truncate">{row.label}</span>
													</span>
												{/if}
											</div>
										{/each}
									{/if}
								</div>
							{/if}
						{/each}
					{/if}
				</div>
			</aside>
			<ResizeHandle
				label={t('domain.git.log.resizeRefs')}
				axis="x"
				class="w-2 shrink-0 text-muted-foreground hover:text-foreground"
				pillClass="h-16 w-1 rounded-full bg-border"
				onResize={resizeLeftBy}
				onReset={() => (leftWidth = 208)}
			/>
		{/if}

		<section class="flex min-w-0 flex-1 flex-col border-r border-border">
			{#if activeKind === 'main'}
				<div class="space-y-1 border-b border-border p-1">
					<div class="flex flex-wrap items-center gap-1">
						<Input
							size="sm"
							value={activeFilters.search}
							placeholder={t('domain.git.log.filterSearch')}
							aria-label={t('domain.git.log.filterSearch')}
							class="min-w-32 flex-1"
							oninput={(event) => {
								if (!activeDoc) return;
								patchFilters(activeDoc.id, {
									search: (event.currentTarget as HTMLInputElement).value,
								});
								applyFilterChange(activeDoc);
							}}
						/>
						<Input
							size="sm"
							value={activeFilters.path}
							placeholder={t('domain.git.log.filterPath')}
							aria-label={t('domain.git.log.filterPath')}
							class="min-w-32 flex-1"
							oninput={(event) => {
								if (!activeDoc) return;
								patchFilters(activeDoc.id, {
									path: (event.currentTarget as HTMLInputElement).value,
								});
								applyFilterChange(activeDoc);
							}}
						/>
						<Input
							size="sm"
							type="number"
							min="1"
							value={activeFilters.sinceDays ? String(activeFilters.sinceDays) : ''}
							placeholder={t('domain.git.log.filterDays')}
							aria-label={t('domain.git.log.filterDays')}
							class="w-24"
							oninput={(event) => {
								if (!activeDoc) return;
								const value = Number((event.currentTarget as HTMLInputElement).value);
								patchFilters(activeDoc.id, {
									sinceDays: Number.isFinite(value) && value > 0 ? value : null,
								});
								applyFilterChange(activeDoc);
							}}
						/>
						<Checkbox
							checked={activeFilters.firstParent}
							label={t('domain.git.log.filterFirstParent')}
							onchange={(checked) => {
								if (!activeDoc) return;
								patchFilters(activeDoc.id, { firstParent: checked });
								applyFilterChange(activeDoc);
							}}
						/>
						<DropdownMenu items={branchScopeItems} label={branchScopeLabel()} width="11rem" />
						{#if anyFilter}
							<Button size="sm" variant="ghost" onclick={clearFilters}>
								{t('domain.git.log.filterClear')}
							</Button>
						{/if}
					</div>
					<div class="flex flex-wrap items-center gap-1">
						{#each activeFilters.branches as name (name)}
							<span class="inline-flex items-center gap-0.5">
								<Chip class="max-w-32 truncate" title={name}>{name}</Chip>
								<button
									type="button"
									class="cursor-pointer rounded p-0.5 text-muted-foreground hover:text-foreground"
									aria-label={t('domain.git.log.removeFilter', { name })}
									onclick={() => toggleBranchFilter(name)}
								>
									<Icon name="x" size="xs" />
								</button>
							</span>
						{/each}
						<DropdownMenu
							items={branchAddItems}
							label={t('domain.git.log.filterBranchAdd')}
							align="left"
							width="14rem"
						/>
						{#each activeFilters.authors as author (author)}
							<span class="inline-flex items-center gap-0.5">
								<Chip class="max-w-40 truncate" title={author}>{author}</Chip>
								<button
									type="button"
									class="cursor-pointer rounded p-0.5 text-muted-foreground hover:text-foreground"
									aria-label={t('domain.git.log.removeFilter', { name: author })}
									onclick={() => toggleAuthorFilter(author)}
								>
									<Icon name="x" size="xs" />
								</button>
							</span>
						{/each}
						<DropdownMenu
							items={authorAddItems}
							label={t('domain.git.log.filterAuthor')}
							align="left"
							width="16rem"
						/>
						<span class="flex-1"></span>
						<Input
							size="sm"
							value={activeData.pin}
							placeholder={t('domain.git.log.pinPlaceholder')}
							aria-label={t('domain.git.log.pinPlaceholder')}
							class="w-44"
							oninput={(event) => onPinInput((event.currentTarget as HTMLInputElement).value)}
							onkeydown={(event) => {
								if (event.key === 'Enter') {
									event.preventDefault();
									schedulePinReload();
								}
							}}
						/>
						<Button size="sm" variant="outline" onclick={schedulePinReload}>
							{t('domain.git.log.go')}
						</Button>
					</div>
				</div>
			{:else}
				<div class="flex items-center gap-1 border-b border-border px-2 py-1">
					<Icon name="history" size="xs" class="shrink-0 text-muted-foreground" />
					<span class="min-w-0 flex-1 truncate text-caption">{activeDoc?.path}</span>
					<Input
						size="sm"
						value={activeData.lineRange}
						placeholder={t('domain.git.log.lineRangePlaceholder')}
						aria-label={t('domain.git.log.lineRangePlaceholder')}
						class="w-32"
						oninput={(event) => onLineRangeInput((event.currentTarget as HTMLInputElement).value)}
						onkeydown={(event) => {
							if (event.key === 'Enter') {
								event.preventDefault();
								reloadFileHistory();
							}
						}}
					/>
					<Button size="sm" variant="outline" onclick={reloadFileHistory}>
						{t('domain.git.log.go')}
					</Button>
				</div>
			{/if}

			{#if activeData.loading && activeData.commits.length === 0}
				<p class="p-3 text-caption text-muted-foreground">{t('common.loading')}</p>
			{:else}
				{#if activeData.error}
					<div class="flex items-center gap-2 border-b border-border p-2">
						<p class="min-w-0 flex-1 text-caption text-destructive">{activeData.error}</p>
						<Button
							size="sm"
							variant="outline"
							onclick={() => activeDoc && void reloadDoc(activeDoc)}
						>
							{t('common.retry')}
						</Button>
					</div>
				{/if}
				{#if activeData.commits.length === 0}
					<p class="p-3 text-caption text-muted-foreground">{t('domain.git.log.empty')}</p>
				{:else}
					<div
						bind:this={listEl}
						class="min-h-0 flex-1 overflow-y-auto"
						role="listbox"
						aria-label={t('domain.git.log.listLabel')}
						tabindex="0"
						onpointerdown={onListPointerDown}
						onscroll={onListScroll}
						onkeydown={onListKeydown}
					>
						{#each activeData.commits as commit, index (commit.id)}
							{@const lane = activeData.graphRows[index]}
							{@const badges = refBadges(commit.refs)}
							{@const active = activeData.selected.includes(commit.id)}
							<!-- Click handling lives on the row because badge and menu buttons are nested controls; the listbox owns keyboard focus. -->
							<!-- svelte-ignore a11y_click_events_have_key_events -->
							<div
								role="option"
								aria-selected={active}
								tabindex="-1"
								data-commit={commit.id}
								class="flex w-full cursor-pointer items-center gap-2 border-b border-border/50 px-2 py-1 text-left hover:bg-[hsl(var(--state-hover))] {active
									? 'bg-[hsl(var(--state-selected))]'
									: ''}"
								oncontextmenu={(event) => openRowMenu(event, commit)}
								onclick={(event) => {
									listEl?.focus({ preventScroll: true });
									if (activeDoc) selectRow(activeDoc, commit, event);
								}}
							>
								<span class="flex min-w-0 flex-1 items-center gap-2">
									<span class="flex h-4 shrink-0 items-center gap-0.5" aria-hidden="true">
										{#if lane}
											{#each lane.active as activeLane, laneIndex (laneIndex)}
												<span
													class="inline-block h-4 w-1 rounded-full {laneIndex === lane.lane
														? lane.active[laneIndex]
															? 'bg-info'
															: 'bg-transparent'
														: activeLane
															? 'bg-border'
															: 'bg-transparent'}"
												></span>
											{/each}
										{/if}
									</span>
									<span class="w-16 shrink-0 font-mono text-micro text-info">{commit.shortId}</span>
									<span class="flex min-w-0 flex-1 flex-col">
										<span class="flex min-w-0 items-center gap-1">
											{#if badges.length > 0}
												<span class="flex max-w-56 shrink-0 items-center gap-0.5 overflow-hidden">
													{#each badges.slice(0, 3) as badge, badgeIndex (badgeIndex)}
														<button
															type="button"
															class="cursor-pointer"
															title={badge.label}
															onclick={(event) => onBadgeClick(event, badge)}
														>
															<Chip tone={badgeTone(badge.kind)} class="max-w-28 truncate"
																>{badge.label}</Chip
															>
														</button>
													{/each}
													{#if badges.length > 3}
														<button
															type="button"
															class="cursor-pointer rounded px-1 text-micro text-muted-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
															onclick={(event) => openBadgePopover(event, badges)}
														>
															{t('domain.git.log.moreRefs', { count: badges.length - 3 })}
														</button>
													{/if}
												</span>
											{/if}
											<span class="min-w-0 flex-1 truncate text-caption">{commit.subject}</span>
										</span>
									</span>
									{#if visibleColumns.author}
										<span
											class="hidden w-28 shrink-0 items-center gap-1 truncate text-micro text-muted-foreground sm:flex"
											title={commit.email}
										>
											<span
												class="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[9px] font-semibold text-background {authorDotClass(
													commit.email,
												)}"
											>
												{authorInitials(commit.author)}
											</span>
											<span class="min-w-0 truncate">{commit.author}</span>
										</span>
									{/if}
									{#if visibleColumns.time}
										<span
											class="w-20 shrink-0 truncate text-right text-micro tabular-nums text-muted-foreground"
											title={absoluteLabel(commit.authorTimestamp)}
											>{relativeLabel(commit.authorTimestamp)}</span
										>
									{/if}
								</span>
								<!-- svelte-ignore a11y_no_static_element_interactions -->
								<span
									class="shrink-0"
									onclick={(event) => event.stopPropagation()}
									onkeydown={(event) => event.stopPropagation()}
								>
									<DropdownMenu
										items={commitMenuItems(commit)}
										label={t('domain.git.log.commitActions')}
										width="15rem"
									/>
								</span>
							</div>
						{/each}
					</div>
				{/if}

				<div class="flex items-center gap-1 border-t border-border px-2 py-1">
					{#if selectedCount > 1}
						<span class="text-micro text-muted-foreground"
							>{t('domain.git.log.selectedCount', { count: selectedCount })}</span
						>
						{#if selectedCount === 2}
							<Button size="sm" variant="outline" onclick={compareSelected}>
								{t('domain.git.log.compareSelected')}
							</Button>
						{/if}
						<Button size="sm" variant="outline" onclick={openSelectedDiff}>
							{t('page.ide.viewSelectedChanges')}
						</Button>
						<Button size="sm" variant="outline" onclick={() => batchAction('cherry-pick')}>
							{t('domain.git.log.cherryPickSelected')}
						</Button>
						<Button size="sm" variant="outline" onclick={() => batchAction('revert')}>
							{t('domain.git.log.revertSelected')}
						</Button>
					{/if}
					{#if selectedCommit}
						<Button size="sm" variant="outline" onclick={() => openRebaseDialog()}>
							{t('domain.git.log.interactiveRebase')}
						</Button>
					{/if}
					<span class="flex-1"></span>
					{#if activeData.reachedCap}
						<span class="text-micro text-muted-foreground">{t('domain.git.log.capReached')}</span>
					{:else if activeData.loadingMore}
						<span class="text-micro text-muted-foreground">{t('common.loading')}</span>
					{:else if activeData.hasMore}
						<Button
							size="sm"
							variant="ghost"
							onclick={() => activeDoc && void loadPage(activeDoc, true)}
						>
							{t('domain.git.log.loadMore')}
						</Button>
					{:else if activeData.commits.length > 0}
						<span class="text-micro text-muted-foreground">{t('domain.git.log.endOfList')}</span>
					{/if}
				</div>
			{/if}
		</section>

		<aside class="flex w-80 shrink-0 flex-col overflow-y-auto p-2">
			{#if selectedCommit}
				<div class={activeData.detailLoading ? 'opacity-60' : ''}>
					<div class="flex items-start gap-1">
						<div class="min-w-0 flex-1">
							<p class="break-words text-caption font-medium">{selectedCommit.subject}</p>
							<p class="mt-0.5 font-mono text-micro text-muted-foreground">
								{selectedCommit.shortId}
								{#if selectedCount > 1}
									· {t('domain.git.log.selectedCount', { count: selectedCount })}
								{/if}
							</p>
						</div>
						<DropdownMenu
							items={commitMenuItems(selectedCommit)}
							label={t('domain.git.log.commitActions')}
							width="15rem"
						/>
					</div>
					{#if selectedCommit.body.trim()}
						<pre
							class="mt-2 whitespace-pre-wrap break-words font-sans text-caption text-muted-foreground">{selectedCommit.body}</pre>
					{/if}
					<div class="mt-2 flex flex-wrap gap-1">
						{#each refBadges(selectedCommit.refs) as badge, index (index)}
							<button
								type="button"
								class="cursor-pointer"
								title={badge.label}
								onclick={(event) => onBadgeClick(event, badge)}
							>
								<Chip tone={badgeTone(badge.kind)}>{badge.label}</Chip>
							</button>
						{/each}
					</div>
					<p class="mt-2 text-micro text-muted-foreground">{fileSubtitle(selectedCommit)}</p>
					{#if committedByOther(selectedCommit)}
						<p class="text-micro text-muted-foreground">
							{t('domain.git.log.committedBy', {
								name: selectedCommit.committerName,
								time: absoluteLabel(selectedCommit.committerTimestamp),
							})}
						</p>
					{/if}
					{#if selectedCommit.parents.length > 0}
						<div class="mt-2 flex flex-wrap items-center gap-1">
							<span class="text-micro text-muted-foreground">{t('domain.git.log.parents')}</span>
							{#each selectedCommit.parents as parent (parent)}
								<button
									type="button"
									class="cursor-pointer rounded px-1 font-mono text-micro text-info hover:bg-[hsl(var(--state-hover))]"
									title={parent}
									onclick={() => activeDoc && void locateCommit(activeDoc, parent)}
								>
									{parent.slice(0, 7)}
								</button>
							{/each}
						</div>
					{/if}

					<div class="mt-3 flex items-center justify-between gap-1">
						<span class="text-micro uppercase tracking-wide text-muted-foreground"
							>{t('domain.git.log.files')}</span
						>
						<span class="ml-auto text-micro text-muted-foreground">{detailFiles.length}</span>
						<DropdownMenu
							items={[
								{
									id: 'tree',
									label: t('domain.git.view.layoutTree'),
									selected: treeMode,
									onselect: () => (fileTreeView = true),
								},
								{
									id: 'flat',
									label: t('domain.git.view.layoutFlat'),
									selected: !treeMode,
									onselect: () => (fileTreeView = false),
								},
							]}
							label={t('domain.git.log.fileLayout')}
							width="10rem"
						/>
					</div>
					{#if activeData.detailLoading && detailFiles.length === 0}
						<p class="mt-1 text-caption text-muted-foreground">{t('common.loading')}</p>
					{:else if detailFiles.length === 0}
						<p class="mt-1 text-caption text-muted-foreground">
							{t('domain.git.log.noFiles')}
						</p>
					{:else if treeMode}
						<div class="mt-1 space-y-0.5">
							{#each fileGroups as group (group.dir)}
								{#if group.dir}
									<button
										type="button"
										class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro text-muted-foreground hover:bg-[hsl(var(--state-hover))]"
										aria-expanded={!isFileDirCollapsed(group.dir)}
										onclick={() => toggleFileDir(group.dir)}
									>
										<Icon
											name={isFileDirCollapsed(group.dir) ? 'chevron-right' : 'chevron-down'}
											size="xs"
										/>
										<Icon name="folder" size="xs" />
										<span class="min-w-0 flex-1 truncate">{group.dir}</span>
									</button>
								{/if}
								{#if !group.dir || !isFileDirCollapsed(group.dir)}
									{#each group.files as file (file.path)}
										{@const commit = selectedCommit}
										<button
											type="button"
											class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left hover:bg-[hsl(var(--state-hover))]"
											style={group.dir ? 'padding-left: 1.25rem' : undefined}
											title={file.path}
											onclick={() => openFileDiff(commit, file.path)}
											oncontextmenu={(event) => openFileMenu(event, file, commit)}
										>
											<span
												class="w-4 shrink-0 text-center font-mono text-micro text-muted-foreground"
												>{formatStatus(file.status)}</span
											>
											<span class="min-w-0 flex-1 truncate text-caption"
												>{group.dir ? file.path.slice(group.dir.length + 1) : file.path}</span
											>
											{#if file.binary}
												<span class="shrink-0 text-micro text-muted-foreground"
													>{t('domain.git.binary')}</span
												>
											{:else if gitPrefs.showLineCounts && (file.additions !== null || file.deletions !== null)}
												<span class="shrink-0 text-micro tabular-nums text-success"
													>+{file.additions ?? 0}</span
												>
												<span class="shrink-0 text-micro tabular-nums text-destructive"
													>-{file.deletions ?? 0}</span
												>
											{/if}
										</button>
									{/each}
								{/if}
							{/each}
						</div>
					{:else}
						<div class="mt-1 space-y-0.5">
							{#each detailFiles as file (file.path)}
								{@const commit = selectedCommit}
								<button
									type="button"
									class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left hover:bg-[hsl(var(--state-hover))]"
									title={file.path}
									onclick={() => openFileDiff(commit, file.path)}
									oncontextmenu={(event) => openFileMenu(event, file, commit)}
								>
									<span class="w-4 shrink-0 text-center font-mono text-micro text-muted-foreground"
										>{formatStatus(file.status)}</span
									>
									<span class="min-w-0 flex-1 truncate text-caption">{file.path}</span>
									{#if file.binary}
										<span class="shrink-0 text-micro text-muted-foreground"
											>{t('domain.git.binary')}</span
										>
									{:else if gitPrefs.showLineCounts && (file.additions !== null || file.deletions !== null)}
										<span class="shrink-0 text-micro tabular-nums text-success"
											>+{file.additions ?? 0}</span
										>
										<span class="shrink-0 text-micro tabular-nums text-destructive"
											>-{file.deletions ?? 0}</span
										>
									{/if}
								</button>
							{/each}
						</div>
					{/if}
				</div>
			{:else}
				<p class="p-2 text-caption text-muted-foreground">{t('domain.git.log.selectCommit')}</p>
			{/if}
		</aside>
	</div>
</div>

<Dialog
	open={rebaseDialog !== null}
	title={t('domain.git.log.interactiveRebase')}
	description={rebaseDialog ? t('domain.git.log.rebaseBase', { base: rebaseDialog.base }) : ''}
	onclose={() => (rebaseDialog = null)}
>
	{#if rebaseDialog}
		<div class="space-y-2">
			<div class="max-h-72 space-y-1 overflow-y-auto">
				{#each rebaseDialog.rows as row, index (row.commit)}
					<div class="flex items-center gap-1 rounded border border-border px-1.5 py-1">
						<DropdownMenu
							items={REBASE_COMMANDS.map((command) => ({
								id: command,
								label: command,
								selected: row.command === command,
								onselect: () => setRebaseCommand(row.commit, command),
							}))}
							label={row.command}
							width="8rem"
						/>
						<span class="w-16 shrink-0 font-mono text-micro text-info"
							>{row.commit.slice(0, 7)}</span
						>
						<span class="min-w-0 flex-1 truncate text-caption">{row.subject}</span>
						<IconButton
							icon="chevron-up"
							label={t('domain.git.log.moveUp')}
							compact
							iconSize="sm"
							disabled={index === 0}
							onclick={() => moveRebaseRowBy(row.commit, -1)}
						/>
						<IconButton
							icon="chevron-down"
							label={t('domain.git.log.moveDown')}
							compact
							iconSize="sm"
							disabled={index === rebaseDialog.rows.length - 1}
							onclick={() => moveRebaseRowBy(row.commit, 1)}
						/>
					</div>
				{/each}
			</div>
			{#if rebaseDialog.rows.filter((row) => row.command === 'reword').length === 1}
				<Textarea
					value={rebaseDialog.message}
					oninput={(event) => {
						if (rebaseDialog) {
							rebaseDialog = {
								...rebaseDialog,
								message: (event.currentTarget as HTMLTextAreaElement).value,
							};
						}
					}}
					placeholder={t('domain.git.todoMessageHint')}
					class="min-h-16"
				/>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (rebaseDialog = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="default"
			disabled={!rebaseDialog || rebaseDialog.rows.length === 0 || !rebaseDialog.base.trim()}
			onclick={submitRebase}
		>
			{t('common.confirm')}
		</Button>
	{/snippet}
</Dialog>

<FloatingPanel
	anchor={badgePopover?.anchor ?? null}
	open={badgePopover !== null}
	side="bottom"
	align="start"
	width="18rem"
	ariaLabel={t('domain.git.log.refPanel')}
	onClose={() => (badgePopover = null)}
>
	<div class="space-y-0.5 p-1">
		{#each badgePopover?.badges ?? [] as badge, index (index)}
			<div class="flex items-center gap-1 rounded px-1 py-0.5 hover:bg-[hsl(var(--state-hover))]">
				<button
					type="button"
					class="min-w-0 flex-1 cursor-pointer text-left"
					title={t('domain.git.log.refCheckoutHint')}
					ondblclick={() => checkoutRef(badge)}
					oncontextmenu={(event) => openRefMenu(event, badge)}
				>
					<Chip tone={badgeTone(badge.kind)} class="max-w-full truncate">{badge.label}</Chip>
				</button>
				<IconButton
					icon="copy"
					label={t('domain.git.log.copyRef', { name: refName(badge) })}
					compact
					variant="ghost"
					onclick={() => void copyText(refName(badge))}
				/>
			</div>
		{/each}
	</div>
</FloatingPanel>

{#if branchMenu}
	<ContextMenu
		x={branchMenu.x}
		y={branchMenu.y}
		title={t('domain.git.view.branchActions', { branch: branchMenu.branch.name })}
		items={branchMenu.items}
		onaction={runBranchMenuAction}
		onclose={() => (branchMenu = null)}
	/>
{/if}
{#if tagMenu}
	<ContextMenu
		x={tagMenu.x}
		y={tagMenu.y}
		title={tagMenu.tag.name}
		items={tagMenu.items}
		onaction={runTagMenuAction}
		onclose={() => (tagMenu = null)}
	/>
{/if}
{#if rowMenu}
	<ContextMenu
		x={rowMenu.x}
		y={rowMenu.y}
		title={rowMenu.commit.shortId}
		items={rowMenu.items}
		onaction={runRowMenuAction}
		onclose={() => (rowMenu = null)}
	/>
{/if}
{#if fileMenu}
	<ContextMenu
		x={fileMenu.x}
		y={fileMenu.y}
		title={fileMenu.file.path}
		items={fileMenu.items}
		onaction={runFileMenuAction}
		onclose={() => (fileMenu = null)}
	/>
{/if}
{#if refMenu}
	<ContextMenu
		x={refMenu.x}
		y={refMenu.y}
		title={refName(refMenu.badge)}
		items={refMenu.items}
		onaction={runRefMenuAction}
		onclose={() => (refMenu = null)}
	/>
{/if}

<Dialog
	open={inputDialog !== null}
	title={inputDialog?.kind === 'tag'
		? t('domain.git.log.tagCommitTitle')
		: inputDialog?.kind === 'branch'
			? inputDialog.baseKind === 'commit'
				? t('domain.git.log.branchFromCommitTitle')
				: t('domain.git.view.newBranchTitle')
			: inputDialog?.kind === 'worktree'
				? t('domain.git.view.worktreeCheckoutTitle')
				: t('domain.git.log.rewordTitle')}
	description={inputDialog?.kind === 'branch' && inputDialog.baseKind === 'commit'
		? t('domain.git.log.nameDialogDesc', { commit: inputDialog.shortId })
		: inputDialog?.kind === 'branch'
			? t('domain.git.view.newBranchDesc', { base: inputDialog.base })
			: inputDialog?.kind === 'worktree'
				? t('domain.git.view.worktreeCheckoutDesc', { branch: inputDialog.base })
				: inputDialog?.kind === 'tag'
					? t('domain.git.log.nameDialogDesc', { commit: inputDialog.shortId })
					: undefined}
	onclose={() => (inputDialog = null)}
>
	{#if inputDialog}
		<div class="space-y-2">
			{#if inputDialog.kind === 'worktree'}
				<Input
					label={t('domain.git.view.worktreePath')}
					value={inputDialog.path}
					placeholder={t('domain.git.view.worktreePathPlaceholder')}
					size="sm"
					oninput={(event) => {
						if (inputDialog) {
							inputDialog = {
								...inputDialog,
								path: (event.currentTarget as HTMLInputElement).value,
							};
						}
					}}
					onkeydown={(event) => {
						if (event.key === 'Enter') void confirmInputDialog();
					}}
				/>
			{:else if inputDialog.kind === 'reword'}
				<Textarea
					label={t('domain.git.log.rewordLabel')}
					value={inputDialog.message}
					oninput={(event) => {
						if (inputDialog) {
							inputDialog = {
								...inputDialog,
								message: (event.currentTarget as HTMLTextAreaElement).value,
							};
						}
					}}
				/>
			{:else}
				<Input
					label={t('domain.git.log.nameLabel')}
					value={inputDialog.name}
					placeholder={t('domain.git.log.namePlaceholder')}
					size="sm"
					oninput={(event) => {
						if (inputDialog) {
							inputDialog = {
								...inputDialog,
								name: (event.currentTarget as HTMLInputElement).value,
							};
						}
					}}
					onkeydown={(event) => {
						if (event.key === 'Enter') void confirmInputDialog();
					}}
				/>
			{/if}
			<div class="flex items-center justify-end gap-2">
				<Button size="sm" variant="ghost" onclick={() => (inputDialog = null)}>
					{t('common.cancel')}
				</Button>
				<Button
					size="sm"
					variant="default"
					disabled={inputDialog.kind === 'worktree'
						? !inputDialog.path.trim()
						: inputDialog.kind === 'reword'
							? !inputDialog.message.trim()
							: !inputDialog.name.trim()}
					onclick={() => void confirmInputDialog()}
				>
					{t('common.confirm')}
				</Button>
			</div>
		</div>
	{/if}
</Dialog>

<Dialog
	open={confirmDialog !== null}
	title={confirmDialog?.title ?? ''}
	description={confirmDialog?.description}
	onclose={() => (confirmDialog = null)}
>
	{#if confirmDialog}
		<div class="space-y-2">
			{#if confirmDialog.guarded}
				<Input
					label={t('domain.git.confirmTarget', { target: confirmDialog.target })}
					value={confirmDialog.input}
					placeholder={confirmDialog.target}
					size="sm"
					oninput={(event) => {
						if (confirmDialog) {
							confirmDialog = {
								...confirmDialog,
								input: (event.currentTarget as HTMLInputElement).value,
							};
						}
					}}
					onkeydown={(event) => {
						if (event.key === 'Enter') void confirmPendingAction();
					}}
				/>
				{#if confirmDialog.input.length > 0 && confirmDialog.input.trim() !== confirmDialog.target}
					<p class="text-micro text-destructive">{t('domain.git.confirmMismatch')}</p>
				{/if}
			{/if}
			<div class="flex items-center justify-end gap-2">
				<Button size="sm" variant="ghost" onclick={() => (confirmDialog = null)}>
					{t('common.cancel')}
				</Button>
				<Button
					size="sm"
					variant="destructive"
					disabled={confirmDialog.guarded && confirmDialog.input.trim() !== confirmDialog.target}
					onclick={() => void confirmPendingAction()}
				>
					{t('common.confirm')}
				</Button>
			</div>
		</div>
	{/if}
</Dialog>
