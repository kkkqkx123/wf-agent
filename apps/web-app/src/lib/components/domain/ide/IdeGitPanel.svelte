<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import DropdownMenu, { type MenuItem } from '#lib/ui/components/DropdownMenu.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { ide, type IdeConn } from '#lib/stores/ide.svelte';
	import { gitActions, type GitActionOutcome } from '#lib/git/action-channel.svelte';
	import {
		availableOperationActions,
		branchPickerGroups,
		buildCommitRequest,
		changeTreeEntries,
		commitBlocker,
		defaultSelectedPaths,
		displayLetter,
		groupChangeFiles,
		hasStaged,
		lineDeltaFor,
		operationActionIds,
		reconcileSelection,
		stashGroups,
		syncPrimaryAction,
		toggleSelectedPath,
		undoCommitTarget,
		type ChangeGroup,
		type ChangeGroupId,
		type CommitBlocker,
		type CommitViewMode,
		type PartialSelectionEntry,
		type SyncAction,
	} from '#lib/git/selection';
	import {
		isUnchangedTemplate,
		scanTodoLines,
		shouldAutoFillTemplate,
		type TodoMatch,
	} from '#lib/git/commit-checks';
	import { commitRowClass, fileRowClass, markerClass } from '#lib/git/tone';
	import { assignGraphLanes } from '#lib/git/graph';
	import { idePanelKeyAction, isEditableKeyTarget, nextRowIndex } from '#lib/git/ide-keys';
	import { partialSelection } from '#lib/git/partial-selection.svelte';
	import {
		readBranchPrefs,
		toggleFavorite,
		toggleTrunk,
		writeBranchPrefs,
		type BranchPrefs,
	} from '#lib/git/branch-prefs';
	import { relativeTimeText } from '#lib/git/log';
	import type {
		AuthorEntry,
		BranchEntry,
		CommitEntry,
		CommitFileEntry,
		GitFile,
		RegistryEntry,
		StashEntry,
	} from '#lib/services/git';
	import {
		discoverRepos,
		getCommitFiles,
		getDiff,
		getPushPreview,
		getStagedDiff,
		getStatus,
	} from '#lib/services/git';
	import type { DiffTarget } from '#lib/ide/diff-tabs';
	import { isConflictedFile, isUntrackedFile } from '#lib/utils/git-badges';
	import { addBackgroundConnection, setDirectory } from '#lib/api/workspace';
	import { shortWorkspaceName } from '#lib/api/client';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { toasts } from '#lib/stores/toast.svelte';
	import { gitPrefs } from '#lib/stores/git-prefs.svelte';
	import { branchWebUrl, openWebUrl } from '#lib/git/links';
	import { parseGitError } from '#lib/git/errors';
	import { suggestCommitMessage } from '#lib/services/git';
	import { currentLocale, t } from '#lib/i18n';

	interface Props {
		onViewFileDiff?: (target: DiffTarget & { conn?: IdeConn }) => void;
	}

	let { onViewFileDiff }: Props = $props();

	interface ViewPrefs {
		mode: CommitViewMode;
		layout: 'flat' | 'tree';
		recentOpen: boolean;
		signoff: boolean;
		noVerify: boolean;
	}

	const PREFS_KEY = 'wf.ide.v1.git.view';
	const DRAFTS_KEY = 'wf.ide.v1.git.drafts';

	function readPrefs(): Partial<ViewPrefs> {
		try {
			if (typeof sessionStorage === 'undefined') return {};
			const parsed = JSON.parse(sessionStorage.getItem(PREFS_KEY) ?? '{}') as Record<
				string,
				unknown
			>;
			return {
				mode: parsed.mode === 'index' || parsed.mode === 'select' ? parsed.mode : undefined,
				layout: parsed.layout === 'tree' || parsed.layout === 'flat' ? parsed.layout : undefined,
				recentOpen: typeof parsed.recentOpen === 'boolean' ? parsed.recentOpen : undefined,
				signoff: typeof parsed.signoff === 'boolean' ? parsed.signoff : undefined,
				noVerify: typeof parsed.noVerify === 'boolean' ? parsed.noVerify : undefined,
			};
		} catch {
			return {};
		}
	}

	function readDrafts(): Record<string, string> {
		try {
			if (typeof sessionStorage === 'undefined') return {};
			const parsed = JSON.parse(sessionStorage.getItem(DRAFTS_KEY) ?? '{}') as unknown;
			if (!parsed || typeof parsed !== 'object') return {};
			const out: Record<string, string> = {};
			for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
				if (typeof value === 'string') out[key] = value;
			}
			return out;
		} catch {
			return {};
		}
	}

	const saved = readPrefs();
	const drafts = readDrafts();
	let viewMode = $state<CommitViewMode>(saved.mode ?? gitPrefs.defaultMode);
	let listLayout = $state<'flat' | 'tree'>(
		saved.layout ?? (gitPrefs.commitTreeDefault ? 'tree' : 'flat'),
	);
	let recentOpen = $state(saved.recentOpen ?? false);
	let signoff = $state(saved.signoff ?? false);
	let noVerify = $state(saved.noVerify ?? false);
	let generatingMessage = $state(false);
	let stashOpen = $state(true);
	let worktreeOpen = $state(true);

	$effect(() => {
		const snapshot: ViewPrefs = {
			mode: viewMode,
			layout: listLayout,
			recentOpen,
			signoff,
			noVerify,
		};
		try {
			if (typeof sessionStorage !== 'undefined') {
				sessionStorage.setItem(PREFS_KEY, JSON.stringify(snapshot));
			}
		} catch {
			// Session storage may be unavailable.
		}
	});

	const panelConn = $derived(ide.active()?.conn ?? ide.mainDir());
	const shard = $derived(ide.gitShard(panelConn));
	const meta = $derived(shard.meta);
	const counts = $derived(shard.counts);
	const files = $derived(shard.files ?? []);
	const refs = $derived(shard.refs);
	const operation = $derived(meta?.operation ?? counts?.operation ?? null);
	const unresolved = $derived(counts?.unresolvedConflicts ?? []);
	const skippedScan = $derived(counts?.conflictScanSkipped ?? []);
	const nestedRoots = $derived(shard.nestedRoots);
	const branches = $derived(refs?.branches ?? shard.history.branches);
	const tags = $derived(refs?.tags ?? []);
	const recentNames = $derived(refs?.recentBranches ?? []);
	const remotes = $derived(refs?.remotes ?? []);
	const worktrees = $derived(refs?.worktrees ?? []);
	const stashList = $derived(refs?.stash ?? []);
	const stashGroupList = $derived(stashGroups(stashList));
	const commits = $derived(shard.history.commits);
	const historyLoaded = $derived(shard.history.loaded);
	const historyLoading = $derived(shard.history.loading);
	const historyLoadingMore = $derived(shard.history.loadingMore);
	const historyHasMore = $derived(shard.history.hasMore);
	const busyAction = $derived(gitActions.busyFor(panelConn));
	const busy = $derived(busyAction !== null);
	let actionError = $state<string | null>(null);
	const channelError = $derived(gitActions.errorFor(panelConn));
	const displayError = $derived(actionError ?? channelError ?? shard.error);
	const errorView = $derived(displayError ? parseGitError(displayError) : null);
	const progressLine = $derived(gitActions.progressLatestFor(panelConn));
	const syncAction = $derived<SyncAction>(syncPrimaryAction(meta));
	const trust = $derived(meta?.trust ?? null);
	const trustBlocked = $derived(trust !== null && trust.state !== 'trusted');
	const outputHistory = $derived(gitActions.outputHistoryFor(panelConn));
	const locationName = $derived(
		shortWorkspaceName(panelConn) || meta?.name || meta?.root || panelConn || t('page.ide.title'),
	);
	const currentBranch = $derived(
		meta?.branch || counts?.branch || branches.find((branch) => branch.current)?.name || '',
	);
	const pushBranch = $derived(currentBranch);
	const pushRemote = $derived.by(() => {
		const upstream = meta?.upstream;
		if (upstream && upstream.includes('/')) return upstream.slice(0, upstream.indexOf('/'));
		const names = remotes.map((remote) => remote.name);
		if (names.includes('origin')) return 'origin';
		return names[0] ?? 'origin';
	});

	let message = $state('');
	let draftConn = '';
	let templateAutoApplied = $state(false);
	let todoMatches = $state<TodoMatch[]>([]);
	let todoSeq = 0;
	let outputOpen = $state(false);
	let pushAck = $state(false);
	let amend = $state(false);
	let amendBackup: string | null = null;
	let lastOperationDraft = $state<string | null>(null);
	let historyIndex = $state(-1);
	let historyDraft: string | null = null;
	const messageHistory = $derived((refs?.myMessages ?? []).slice(0, 6));

	$effect(() => {
		const next = panelConn;
		if (next === draftConn) return;
		if (draftConn) drafts[draftConn] = untrack(() => message);
		draftConn = next;
		message = drafts[next] ?? '';
		templateAutoApplied = false;
		amend = false;
		amendBackup = null;
		lastOperationDraft = null;
		historyIndex = -1;
		historyDraft = null;
	});

	$effect(() => {
		if (draftConn) drafts[draftConn] = message;
		try {
			if (typeof sessionStorage !== 'undefined') {
				sessionStorage.setItem(DRAFTS_KEY, JSON.stringify(drafts));
			}
		} catch {
			// Session storage may be unavailable.
		}
	});

	$effect(() => {
		void shard.version;
		void shard.epoch;
		const conn = panelConn;
		void ide.ensureGitSnapshot(conn);
		void ide.ensureGitExtras(conn);
		void ide.ensureGitHistory(conn);
		void gitActions.ensureRegistry(conn || undefined);
	});

	$effect(() => {
		const draft = operation?.messageDraft ?? null;
		if (operation?.state === 'merge' && draft && draft !== lastOperationDraft) {
			lastOperationDraft = draft;
			if (untrack(() => message).trim() === '') message = draft;
		}
	});

	$effect(() => {
		const template = refs?.messageTemplate ?? null;
		const conn = panelConn;
		void conn;
		if (templateAutoApplied) return;
		if (untrack(() => amend)) return;
		if (shouldAutoFillTemplate(untrack(() => message), template)) {
			message = template ?? '';
			templateAutoApplied = true;
		}
	});

	$effect(() => {
		const conn = panelConn;
		const currentFiles = files;
		const selected = selectedPaths;
		const mode = viewMode;
		const version = shard.version;
		const partial = partialPaths;
		void version;
		const token = ++todoSeq;
		if (!conn || currentFiles.length === 0 || busy) {
			todoMatches = [];
			return;
		}
		const selectedSet = mode === 'index' ? null : new Set([...selected, ...partial]);
		void (async () => {
			try {
				const source =
					mode === 'index'
						? await getStagedDiff(undefined, conn || undefined)
						: await getDiff(undefined, conn || undefined);
				if (token !== todoSeq) return;
				const relevant = selectedSet
					? source.filter((file) => selectedSet.has(file.path))
					: source;
				todoMatches = scanTodoLines(relevant.map((file) => ({ path: file.path, file })));
			} catch {
				if (token === todoSeq) todoMatches = [];
			}
		})();
	});

	$effect(() => {
		if (viewMode === 'select' && amend) {
			amend = false;
			if (amendBackup !== null) {
				message = amendBackup;
				amendBackup = null;
			}
		}
	});

	$effect(() => {
		const conn = panelConn;
		const depth = gitPrefs.scanDepth;
		void loadDiscovered(conn, depth);
	});

	async function loadDiscovered(conn: string, depth: number): Promise<void> {
		if (!conn) {
			discovered = [];
			return;
		}
		const token = ++discoveredToken;
		try {
			const view = await discoverRepos(depth, conn);
			if (token !== discoveredToken) return;
			const skip = new Set([conn, view.currentRoot ?? '']);
			const roots = view.roots.filter((root) => !skip.has(root));
			discovered = roots.map((root) => ({
				root,
				loading: true,
				branch: '',
				ahead: 0,
				behind: 0,
				changes: 0,
				failed: false,
			}));
			await Promise.all(
				roots.map(async (root) => {
					let patch: Partial<DiscoveredRepoSummary>;
					try {
						const status = await getStatus(root);
						patch = {
							loading: false,
							branch: status.branch,
							ahead: status.ahead,
							behind: status.behind,
							changes: status.staged + status.unstaged + status.untracked + status.conflicted,
						};
					} catch {
						patch = { loading: false, failed: true };
					}
					if (token !== discoveredToken) return;
					discovered = discovered.map((entry) =>
						entry.root === root ? { ...entry, ...patch } : entry,
					);
				}),
			);
		} catch {
			if (token === discoveredToken) discovered = [];
		}
	}

	let selectedPaths = $state<string[]>([]);
	let selectionSeeded = false;
	let previousFiles: GitFile[] = [];
	let selectionConn = '';

	$effect(() => {
		const conn = panelConn;
		const currentFiles = files;
		const currentMode = viewMode;
		if (conn !== selectionConn) {
			selectionConn = conn;
			selectionSeeded = false;
		}
		const prevSelected = untrack(() => selectedPaths);
		const prevFiles = untrack(() => previousFiles);
		if (currentMode === 'select') {
			selectedPaths = selectionSeeded
				? reconcileSelection(prevSelected, prevFiles, currentFiles, currentMode)
				: defaultSelectedPaths(currentFiles, currentMode);
		} else {
			selectedPaths = [];
		}
		previousFiles = currentFiles;
		selectionSeeded = true;
		partialSelection.prune(
			conn,
			currentFiles.map((file) => file.path),
		);
	});

	const selectedSet = $derived(new SvelteSet(selectedPaths));
	const groups = $derived(groupChangeFiles(files, viewMode));
	const collapsedGroups = new SvelteSet<ChangeGroupId>();
	const collapsedDirs = new SvelteSet<string>();
	const partialMap = $derived.by(() => {
		const out: Record<string, PartialSelectionEntry[]> = {};
		for (const path of partialSelection.pathsFor(panelConn)) {
			const entries = partialSelection.forPath(panelConn, path);
			if (entries.length > 0) out[path] = entries;
		}
		return out;
	});
	const partialPaths = $derived(Object.keys(partialMap));
	const hasLocalChanges = $derived(files.length > 0);
	const blocker = $derived(
		commitBlocker({
			mode: viewMode,
			message,
			selected: selectedPaths,
			files,
			unresolvedConflicts: unresolved,
			busy,
			amend,
			partialPaths,
			templateUnchanged:
				templateAutoApplied && isUnchangedTemplate(message, refs?.messageTemplate ?? null),
		}),
	);

	interface PanelRow {
		key: string;
		kind: 'file' | 'dir';
		groupId: ChangeGroupId;
		file?: GitFile;
		dirPath?: string;
	}
	const panelRows = $derived.by((): PanelRow[] => {
		const rows: PanelRow[] = [];
		for (const group of groups) {
			if (collapsedGroups.has(group.id)) continue;
			for (const entry of changeTreeEntries(group.files, listLayout, collapsedDirs)) {
				if (entry.kind === 'dir') {
					rows.push({
						key: `${group.id}:d:${entry.path}`,
						kind: 'dir',
						groupId: group.id,
						dirPath: entry.path,
					});
				} else {
					rows.push({
						key: `${group.id}:f:${entry.file.path}`,
						kind: 'file',
						groupId: group.id,
						file: entry.file,
					});
				}
			}
		}
		return rows;
	});
	let activeRowKey = $state<string | null>(null);
	let panelRoot = $state<HTMLDivElement | null>(null);
	const activeRowIndex = $derived(panelRows.findIndex((row) => row.key === activeRowKey));

	$effect(() => {
		const element = panelRoot;
		if (!element) return;
		const handleKeydown = (event: KeyboardEvent): void => onPanelKeydown(event);
		const handleMousedown = (event: MouseEvent): void => {
			if (event.target === element) element.focus();
		};
		element.addEventListener('keydown', handleKeydown);
		element.addEventListener('mousedown', handleMousedown);
		return () => {
			element.removeEventListener('keydown', handleKeydown);
			element.removeEventListener('mousedown', handleMousedown);
		};
	});
	function panelDialogOpen(): boolean {
		return (
			branchOpen ||
			confirmRequest !== null ||
			newBranchTarget !== null ||
			worktreeTarget !== null ||
			worktreeChoice !== null ||
			pushDialog !== null ||
			pullDialog ||
			syncDialog ||
			stashDialogOpen ||
			renameBranchTarget !== null ||
			dirtyCheckout !== null
		);
	}

	async function moveActiveRow(delta: 1 | -1): Promise<void> {
		const index = nextRowIndex(activeRowIndex, panelRows.length, delta);
		const row = panelRows[index];
		if (!row) return;
		activeRowKey = row.key;
		await tick();
		const element = panelRoot?.querySelector<HTMLElement>(
			`[data-git-row="${CSS.escape(row.key)}"]`,
		);
		element?.scrollIntoView({ block: 'nearest' });
		element?.focus({ preventScroll: true });
	}

	async function toggleActiveRow(): Promise<void> {
		const row = panelRows.find((entry) => entry.key === activeRowKey) ?? panelRows[activeRowIndex];
		if (!row) return;
		if (row.kind === 'dir') {
			toggleDir(row.dirPath ?? '');
			return;
		}
		if (!row.file) return;
		if (viewMode === 'select') {
			selectedPaths = toggleSelectedPath(selectedPaths, row.file.path);
			return;
		}
		if (isConflictedFile(row.file)) return;
		await act('stage.toggle', { path: row.file.path });
	}

	function openActiveRow(): void {
		const row = panelRows.find((entry) => entry.key === activeRowKey) ?? panelRows[activeRowIndex];
		if (!row) return;
		if (row.kind === 'dir') {
			toggleDir(row.dirPath ?? '');
			return;
		}
		if (row.file) openChangeDiff(row.groupId, row.file);
	}

	function discardActiveRow(): void {
		const row = panelRows.find((entry) => entry.key === activeRowKey) ?? panelRows[activeRowIndex];
		if (!row || row.kind !== 'file' || !row.file) return;
		if (isConflictedFile(row.file)) return;
		requestDiscard(row.groupId, row.file);
	}

	function onPanelKeydown(event: KeyboardEvent): void {
		const target = event.target as HTMLElement | null;
		const inRow = target?.closest?.('[data-git-row]') != null;
		if (target !== panelRoot && !inRow) return;
		const action = idePanelKeyAction({
			key: event.key,
			metaKey: event.metaKey,
			ctrlKey: event.ctrlKey,
			altKey: event.altKey,
			shiftKey: event.shiftKey,
			editableTarget: isEditableKeyTarget(event.target),
			dialogOpen: panelDialogOpen(),
		});
		if (!action) return;
		if (action.kind === 'move') {
			event.preventDefault();
			void moveActiveRow(action.delta);
			return;
		}
		if (action.kind === 'toggle') {
			event.preventDefault();
			void toggleActiveRow();
			return;
		}
		if (action.kind === 'open') {
			event.preventDefault();
			openActiveRow();
			return;
		}
		if (action.kind === 'discard') {
			event.preventDefault();
			discardActiveRow();
			return;
		}
		if (action.kind === 'refresh') {
			event.preventDefault();
			void ide.refreshGit(panelConn);
			return;
		}
		activeRowKey = null;
	}

	interface CommitCardState {
		commit: CommitEntry;
		x: number;
		y: number;
	}
	let commitCard = $state<CommitCardState | null>(null);
	let commitFilesCache = $state<Record<string, CommitFileEntry[]>>({});
	let commitFilesLoading = $state<Record<string, boolean>>({});
	let commitFilesFailed = $state<Record<string, boolean>>({});

	function commitCardKey(id: string): string {
		return `${panelConn}\n${id}`;
	}

	async function loadCommitCardFiles(id: string): Promise<void> {
		const key = commitCardKey(id);
		if (commitFilesCache[key] || commitFilesLoading[key] || commitFilesFailed[key]) return;
		commitFilesLoading = { ...commitFilesLoading, [key]: true };
		try {
			const rows = await getCommitFiles(id, panelConn || undefined);
			commitFilesCache = { ...commitFilesCache, [key]: rows };
		} catch {
			commitFilesFailed = { ...commitFilesFailed, [key]: true };
		} finally {
			const next = { ...commitFilesLoading };
			delete next[key];
			commitFilesLoading = next;
		}
	}

	function openCommitCard(event: Event, commit: CommitEntry): void {
		const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
		const width = 320;
		const maxLeft = typeof window === 'undefined' ? rect.left : window.innerWidth - width - 8;
		const maxTop = typeof window === 'undefined' ? rect.bottom : window.innerHeight - 220;
		commitCard = {
			commit,
			x: Math.max(8, Math.min(rect.left, maxLeft)),
			y: Math.max(8, Math.min(rect.bottom + 4, maxTop)),
		};
		void loadCommitCardFiles(commit.id);
	}

	function closeCommitCard(): void {
		commitCard = null;
	}

	function commitBadges(commit: CommitEntry): Array<{ label: string; tone: string }> {
		const out: Array<{ label: string; tone: string }> = [];
		if (commit.refs.headBranch) out.push({ label: commit.refs.headBranch, tone: 'text-warning' });
		else if (commit.refs.head)
			out.push({ label: t('domain.git.view.headRef'), tone: 'text-warning' });
		const local = commit.refs.localBranches.filter((name) => name !== commit.refs.headBranch);
		if (local[0] && out.length < 2) out.push({ label: local[0], tone: 'text-info' });
		const tag = commit.refs.tags[0];
		if (tag && out.length < 2) out.push({ label: tag, tone: 'text-success' });
		return out.slice(0, 2);
	}

	const recentCommits = $derived(commits.slice(0, 8));
	const laneTones = ['text-info', 'text-success', 'text-warning', 'text-destructive'];
	const recentLanes = $derived(
		assignGraphLanes(recentCommits.map((commit) => ({ id: commit.id, parents: commit.parents })))
			.rows,
	);
	const recentLaneById = $derived(new Map(recentLanes.map((row) => [row.id, row] as const)));

	let branchPrefs = $state<BranchPrefs>({ favorites: [], trunk: null });
	$effect(() => {
		const root = meta?.root ?? '';
		branchPrefs = readBranchPrefs(root);
	});
	let renameBranchTarget = $state<{ from: string; name: string } | null>(null);
	let dirtyCheckout = $state<{ branch: BranchEntry } | null>(null);

	function updateBranchPrefs(next: BranchPrefs): void {
		branchPrefs = next;
		writeBranchPrefs(meta?.root ?? '', next);
	}

	function toggleFavoriteBranch(branch: BranchEntry): void {
		updateBranchPrefs(toggleFavorite(branchPrefs, branch.name));
	}

	function toggleTrunkBranch(branch: BranchEntry): void {
		updateBranchPrefs(toggleTrunk(branchPrefs, branch.name));
	}

	let branchOpen = $state(false);
	let branchFilter = $state('');
	const branchGroups = $derived(branchPickerGroups(branches, tags, recentNames));
	const filteredBranchGroups = $derived.by(() => {
		const needle = branchFilter.trim().toLowerCase();
		const match = (name: string): boolean => needle === '' || name.toLowerCase().includes(needle);
		const favorites: BranchEntry[] = [];
		const local: BranchEntry[] = [];
		for (const branch of branchGroups.local.filter((entry) => match(entry.name))) {
			if (branchPrefs.favorites.includes(branch.name)) favorites.push(branch);
			else local.push(branch);
		}
		return {
			favorites,
			recent: branchGroups.recent
				.filter((branch) => match(branch.name))
				.filter((branch) => !branchPrefs.favorites.includes(branch.name)),
			local,
			remote: branchGroups.remote.filter((branch) => match(branch.name)),
			tags: branchGroups.tags.filter((tag) => match(tag.name)),
		};
	});
	const currentBranchRow = $derived(branches.find((branch) => branch.current) ?? null);

	interface ConfirmRequest {
		title: string;
		description: string;
		confirmLabel: string;
		action: string;
		params: Record<string, string>;
		danger?: boolean;
	}
	let confirmRequest = $state<ConfirmRequest | null>(null);

	interface PushDialog {
		action: 'push' | 'push.force';
		remote: string;
		branch: string;
		preview: CommitEntry[];
		loading: boolean;
		previewError: string | null;
		upstreamRewritten: boolean;
	}
	let pushDialog = $state<PushDialog | null>(null);
	let pullDialog = $state(false);
	let pullMode = $state<'default' | 'merge' | 'rebase' | 'ff-only'>('default');
	let pullAutostash = $state(false);
	let syncDialog = $state(false);

	interface DiscoveredRepoSummary {
		root: string;
		loading: boolean;
		branch: string;
		ahead: number;
		behind: number;
		changes: number;
		failed: boolean;
	}
	let discovered = $state<DiscoveredRepoSummary[]>([]);
	let discoveredToken = 0;
	let worktreeChoice = $state<string | null>(null);

	let newBranchTarget = $state<{ base: string | null; name: string } | null>(null);
	let newBranchName = $state('');
	let worktreeTarget = $state<{ branch: string; base: string | null; exists: boolean } | null>(
		null,
	);
	let worktreePath = $state('');

	let stashDialogOpen = $state(false);
	let stashMessage = $state('');
	let stashIncludeUntracked = $state(false);
	let stashSelectedOnly = $state(false);

	async function act(
		action: string,
		params: Record<string, string>,
	): Promise<GitActionOutcome | null> {
		actionError = null;
		if (trustBlocked && !action.startsWith('trust.')) {
			actionError = t('page.ide.trustBlockedReason');
			return null;
		}
		try {
			const outcome = await gitActions.runGitAction({
				action,
				params,
				directory: panelConn || undefined,
			});
			const path = params.path;
			if (
				outcome !== null &&
				path &&
				(action.startsWith('stage.') ||
					action.startsWith('unstage.') ||
					action.startsWith('discard'))
			) {
				partialSelection.clear(panelConn, path);
			}
			return outcome;
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
			return null;
		}
	}

	function toggleGroup(id: ChangeGroupId): void {
		if (collapsedGroups.has(id)) collapsedGroups.delete(id);
		else collapsedGroups.add(id);
	}

	function toggleDir(path: string): void {
		if (collapsedDirs.has(path)) collapsedDirs.delete(path);
		else collapsedDirs.add(path);
	}

	function groupLabel(id: ChangeGroupId): string {
		switch (id) {
			case 'conflicted':
				return t('domain.git.conflicted');
			case 'staged':
				return t('domain.git.staged');
			case 'untracked':
				return t('domain.git.untracked');
			case 'changes':
				return viewMode === 'select' ? t('domain.git.view.changes') : t('domain.git.unstaged');
		}
	}

	function allGroupSelected(group: ChangeGroup): boolean {
		return group.files.length > 0 && group.files.every((file) => selectedSet.has(file.path));
	}

	function setGroupSelected(group: ChangeGroup, next: boolean): void {
		const nextSet = new SvelteSet(selectedPaths);
		for (const file of group.files) {
			if (next) nextSet.add(file.path);
			else nextSet.delete(file.path);
		}
		selectedPaths = [...nextSet];
	}

	function openChangeDiff(group: ChangeGroupId, file: GitFile): void {
		onViewFileDiff?.({
			path: file.path,
			base: group === 'staged' ? { kind: 'staged' } : { kind: 'unstaged' },
			conn: panelConn,
		});
	}

	function requestDiscard(group: ChangeGroupId, file: GitFile): void {
		confirmRequest = {
			title: t('domain.git.view.discardTitle'),
			description: t('domain.git.view.discardDesc', { path: file.path }),
			confirmLabel: t('page.ide.discardChanges'),
			action: group === 'staged' ? 'discard' : 'discard.unstaged',
			params: { path: file.path },
			danger: true,
		};
	}

	function requestStashDrop(entry: StashEntry): void {
		confirmRequest = {
			title: t('domain.git.view.stashDropTitle'),
			description: t('domain.git.view.stashDropDesc', { name: entry.name }),
			confirmLabel: t('domain.git.view.stashDrop'),
			action: 'stash.drop',
			params: { index: String(entry.index), id: entry.id },
			danger: true,
		};
	}

	async function confirmAction(): Promise<void> {
		const request = confirmRequest;
		confirmRequest = null;
		if (!request || busy) return;
		await act(request.action, request.params);
	}

	function blockerReason(blockerValue: CommitBlocker | null): string {
		switch (blockerValue) {
			case 'busy':
				return t('domain.git.view.blockedBusy');
			case 'unresolved-conflicts':
				return t('domain.git.view.blockedConflicts');
			case 'amend-requires-index':
				return t('domain.git.view.blockedAmend');
			case 'no-selection':
				return t('domain.git.view.blockedSelection');
			case 'nothing-staged':
				return t('domain.git.view.blockedStaged');
			case 'empty-message':
				return t('domain.git.view.blockedMessage');
			case 'unchanged-template':
				return t('domain.git.view.blockedTemplate');
			default:
				return '';
		}
	}

	async function commit(andPush = false): Promise<void> {
		if (blocker || busy) return;
		const request = buildCommitRequest({
			mode: viewMode,
			message,
			selected: selectedPaths,
			files,
			amend,
			signoff,
			noVerify,
			partial: partialMap,
		});
		if (!request) return;
		const ok = await act(request.action, request.params);
		if (ok === null) return;
		partialSelection.clearPaths(panelConn, [...new Set([...selectedPaths, ...partialPaths])]);
		message = '';
		templateAutoApplied = false;
		amend = false;
		amendBackup = null;
		resetMessageHistory();
		if (andPush) await openPush(false);
	}

	function setAmend(next: boolean): void {
		if (next) {
			amendBackup = message;
			const head = commits.find((commitEntry) => commitEntry.id === meta?.head);
			if (head) {
				message = head.body ? `${head.subject}\n\n${head.body}` : head.subject;
			}
		} else if (amendBackup !== null) {
			message = amendBackup;
			amendBackup = null;
		}
		amend = next;
	}

	function applyTemplate(): void {
		const template = refs?.messageTemplate ?? '';
		if (template) {
			message = template;
			templateAutoApplied = true;
		}
	}

	function resetMessageHistory(): void {
		historyIndex = -1;
		historyDraft = null;
	}

	function browseMessageHistory(direction: 1 | -1): void {
		const rows = messageHistory;
		if (rows.length === 0) return;
		if (direction > 0) {
			if (historyIndex === -1) historyDraft = message;
			if (historyIndex + 1 >= rows.length) return;
			historyIndex += 1;
			message = rows[historyIndex] ?? '';
			return;
		}
		if (historyIndex < 0) return;
		historyIndex -= 1;
		if (historyIndex < 0) {
			if (historyDraft !== null) message = historyDraft;
			historyDraft = null;
			return;
		}
		message = rows[historyIndex] ?? '';
	}

	function onMessageKeydown(event: KeyboardEvent): void {
		const element = event.currentTarget as HTMLTextAreaElement;
		if (event.key === 'Escape' && historyIndex >= 0) {
			event.preventDefault();
			const draft = historyDraft;
			resetMessageHistory();
			if (draft !== null) message = draft;
			return;
		}
		if (element.selectionStart !== element.selectionEnd) return;
		if (event.key === 'ArrowUp' && (element.selectionStart === 0 || message === '')) {
			event.preventDefault();
			browseMessageHistory(1);
			return;
		}
		if (event.key === 'ArrowDown' && historyIndex >= 0) {
			event.preventDefault();
			browseMessageHistory(-1);
		}
	}

	function historyMenuItems(): MenuItem[] {
		const rows = refs?.myMessages ?? [];
		if (rows.length === 0) {
			return [
				{
					id: 'empty',
					label: t('domain.git.view.noHistory'),
					disabled: true,
				},
			];
		}
		return rows.slice(0, 6).map((row, index) => ({
			id: `history-${index}`,
			label: row,
			onselect: () => {
				message = row;
			},
		}));
	}

	function coAuthorMenuItems(): MenuItem[] {
		const rows: AuthorEntry[] = refs?.recentAuthors ?? [];
		if (rows.length === 0) {
			return [{ id: 'empty', label: t('domain.git.view.noAuthors'), disabled: true }];
		}
		return rows.slice(0, 6).map((author, index) => ({
			id: `author-${index}`,
			label: `${author.name} <${author.email}>`,
			onselect: () => {
				const line = `Co-authored-by: ${author.name} <${author.email}>`;
				if (message.includes(line)) return;
				const trimmed = message.trimEnd();
				message = trimmed ? `${trimmed}\n\n${line}` : line;
			},
		}));
	}

	function openStashDialog(): void {
		stashMessage = '';
		stashIncludeUntracked = false;
		stashSelectedOnly = false;
		stashDialogOpen = true;
	}

	async function confirmStash(): Promise<void> {
		if (busy) return;
		const params: Record<string, string> = {};
		if (stashMessage.trim()) params.message = stashMessage.trim();
		const paths = viewMode === 'select' && stashSelectedOnly ? selectedPaths : [];
		if (paths.length > 0) {
			params.paths = paths.join('\n');
		} else if (stashIncludeUntracked) {
			params.include_untracked = 'true';
		}
		stashDialogOpen = false;
		await act('stash.push', params);
		stashMessage = '';
		stashSelectedOnly = false;
	}

	async function openPush(force: boolean): Promise<void> {
		if (!pushBranch) return;
		const remote = pushRemote;
		const branch = pushBranch;
		if (!force && !gitPrefs.confirmPush) {
			await act('push', { remote, branch });
			return;
		}
		pushAck = false;
		pushDialog = {
			action: force ? 'push.force' : 'push',
			remote,
			branch,
			preview: [],
			loading: true,
			previewError: null,
			upstreamRewritten: Boolean(meta?.upstreamRewritten),
		};
		try {
			const rows = await getPushPreview(remote, branch, panelConn || undefined);
			if (pushDialog && pushDialog.remote === remote && pushDialog.branch === branch) {
				pushDialog.preview = rows;
				pushDialog.loading = false;
			}
		} catch (e) {
			if (pushDialog && pushDialog.remote === remote && pushDialog.branch === branch) {
				pushDialog.previewError = e instanceof Error ? e.message : String(e);
				pushDialog.loading = false;
			}
		}
	}

	async function confirmPush(): Promise<void> {
		const dialog = pushDialog;
		if (!dialog || busy) return;
		if (dialog.upstreamRewritten && !pushAck) return;
		pushDialog = null;
		pushAck = false;
		await act(dialog.action, { remote: dialog.remote, branch: dialog.branch });
	}

	function openPull(): void {
		pullMode = gitPrefs.pullDefault;
		pullAutostash = false;
		pullDialog = true;
	}

	async function confirmPull(): Promise<void> {
		if (busy || !pushBranch) return;
		const params: Record<string, string> = { remote: pushRemote, branch: pushBranch };
		if (pullMode !== 'default') params.mode = pullMode;
		if (pullAutostash && pullMode !== 'ff-only') params.autostash = 'true';
		pullDialog = false;
		await act('pull', params);
	}

	function syncMenuItems(): MenuItem[] {
		return [
			{
				id: 'fetch',
				label: t('domain.git.view.fetch'),
				onselect: () => void act('fetch', { prune: 'true' }),
			},
			{
				id: 'pull',
				label: t('domain.git.view.pull'),
				onselect: () => openPull(),
			},
			{
				id: 'push',
				label: t('domain.git.view.push'),
				disabled: !pushBranch,
				onselect: () => void openPush(false),
			},
			{
				id: 'force-push',
				label: t('domain.git.view.forcePush'),
				disabled: !pushBranch || !meta?.upstream,
				onselect: () => void openPush(true),
			},
			{
				id: 'refresh',
				label: t('domain.git.view.refresh'),
				onselect: () => {
					void ide.refreshGit(panelConn);
				},
			},
		];
	}

	function locationItems(): MenuItem[] {
		const items: MenuItem[] = [];
		const listed = new Set<string>([
			panelConn,
			meta?.root ?? '',
			...ide.connectionDirs(),
			...worktrees.map((worktree) => worktree.path),
		]);
		for (const conn of ide.connectionDirs()) {
			if (conn === panelConn) continue;
			items.push({
				id: `conn:${conn}`,
				label: shortWorkspaceName(conn) || conn,
				onselect: () => switchDirectory(conn),
			});
		}
		for (const worktree of worktrees) {
			if (worktree.path === meta?.root || worktree.path === panelConn) continue;
			items.push({
				id: `wt:${worktree.path}`,
				label: `${worktree.branch || t('domain.git.view.detached')} · ${worktree.path}`,
				onselect: () => chooseWorktreeOpen(worktree.path),
			});
		}
		const otherRepos = discovered.filter((repo) => !listed.has(repo.root));
		if (otherRepos.length > 0) {
			items.push({
				id: 'discovered-label',
				label: t('domain.git.view.discoveredRepos'),
				disabled: true,
			});
			for (const repo of otherRepos) {
				const summary = repo.loading
					? t('domain.git.view.discovering')
					: repo.failed
						? t('domain.git.view.discoverFailed')
						: `${repo.branch || 'HEAD'}${repo.ahead > 0 ? ` ↑${repo.ahead}` : ''}${repo.behind > 0 ? ` ↓${repo.behind}` : ''} · ${t('domain.git.view.changeCount', { count: repo.changes })}`;
				items.push({
					id: `repo:${repo.root}`,
					label: `${shortWorkspaceName(repo.root) || repo.root} · ${summary}`,
					onselect: () => switchDirectory(repo.root),
				});
			}
		}
		return items;
	}

	function chooseWorktreeOpen(path: string): void {
		if (gitPrefs.worktreeOpen === 'ask') {
			worktreeChoice = path;
			return;
		}
		void applyWorktreeOpen(path, gitPrefs.worktreeOpen);
	}

	async function applyWorktreeOpen(path: string, mode: 'connection' | 'replace'): Promise<void> {
		const outcome = await act('worktree.switch', { path });
		if (!outcome?.directory) return;
		if (mode === 'connection') addBackgroundConnection(outcome.directory);
		else setDirectory(outcome.directory);
	}

	function switchDirectory(conn: string): void {
		setDirectory(conn);
	}

	function remoteOf(branch: BranchEntry): string {
		const slash = branch.name.indexOf('/');
		return slash > 0 ? branch.name.slice(0, slash) : 'origin';
	}

	function remoteShort(branch: BranchEntry): string {
		const slash = branch.name.indexOf('/');
		return slash > 0 ? branch.name.slice(slash + 1) : branch.name;
	}

	function checkoutBranch(branch: BranchEntry): void {
		branchOpen = false;
		if (branch.current) return;
		if (hasLocalChanges) {
			dirtyCheckout = { branch };
			return;
		}
		void performCheckout(branch, false);
	}

	async function performCheckout(branch: BranchEntry, stashFirst: boolean): Promise<void> {
		dirtyCheckout = null;
		if (stashFirst) {
			const stashed = await act('stash.push', { include_untracked: 'true' });
			if (stashed === null) return;
		}
		if (branch.remote) {
			await act('remote-branch.checkout', {
				remote: remoteOf(branch),
				branch: remoteShort(branch),
			});
		} else {
			await act('branch.checkout', { branch: branch.name });
		}
	}

	function openRenameBranch(branch: BranchEntry): void {
		branchOpen = false;
		renameBranchTarget = { from: branch.name, name: branch.name };
	}

	async function confirmRenameBranch(): Promise<void> {
		const target = renameBranchTarget;
		const to = target?.name.trim() ?? '';
		if (!target || !to || to === target.from || busy) return;
		renameBranchTarget = null;
		const outcome = await act('branch.rename', { from: target.from, to });
		if (outcome === null) return;
		const next: BranchPrefs = {
			favorites: branchPrefs.favorites.map((name) => (name === target.from ? to : name)),
			trunk: branchPrefs.trunk === target.from ? to : branchPrefs.trunk,
		};
		updateBranchPrefs(next);
	}

	function copyBranchName(branch: BranchEntry): void {
		branchOpen = false;
		void copyPlainText(branch.name).then((ok) => {
			if (ok) toasts.success(t('common.copied'));
			else toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
		});
	}

	function requestWorktreeRemove(path: string): void {
		confirmRequest = {
			title: t('domain.git.view.worktreeRemoveTitle'),
			description: t('domain.git.view.worktreeRemoveDesc', { path }),
			confirmLabel: t('domain.git.view.worktreeRemove'),
			action: 'worktree.remove',
			params: { path },
			danger: true,
		};
	}

	function requestWorktreePrune(): void {
		confirmRequest = {
			title: t('domain.git.view.worktreePruneTitle'),
			description: t('domain.git.view.worktreePruneDesc'),
			confirmLabel: t('domain.git.view.worktreePrune'),
			action: 'worktree.prune',
			params: {},
			danger: true,
		};
	}

	async function approveTrust(): Promise<void> {
		if (!trust || busy) return;
		await act('trust.approve', { fingerprint: trust.fingerprint });
		void ide.refreshGit(panelConn);
	}

	async function ignoreTrust(): Promise<void> {
		if (busy) return;
		await act('trust.ignore', {});
		void ide.refreshGit(panelConn);
	}

	function mergeBranch(branch: BranchEntry): void {
		branchOpen = false;
		if (branch.remote) {
			void act('remote-branch.merge', { remote: remoteOf(branch), branch: remoteShort(branch) });
		} else {
			void act('branch.merge', { branch: branch.name });
		}
	}

	function requestRebase(branch: BranchEntry): void {
		branchOpen = false;
		confirmRequest = {
			title: t('domain.git.view.branchRebaseTitle'),
			description: t('domain.git.view.branchRebaseDesc', { branch: branch.name }),
			confirmLabel: t('domain.git.view.rebaseOnto'),
			action: branch.remote ? 'remote-branch.rebase' : 'branch.rebase',
			params: branch.remote
				? { remote: remoteOf(branch), branch: remoteShort(branch) }
				: { onto: branch.name },
			danger: true,
		};
	}

	function requestDeleteBranch(branch: BranchEntry): void {
		branchOpen = false;
		confirmRequest = {
			title: t('domain.git.view.branchDeleteTitle'),
			description: t('domain.git.view.branchDeleteDesc', { branch: branch.name }),
			confirmLabel: t('domain.git.view.deleteBranch'),
			action: branch.remote ? 'remote-branch.delete' : 'branch.delete',
			params: branch.remote
				? { remote: remoteOf(branch), branch: remoteShort(branch) }
				: { branch: branch.name },
			danger: true,
		};
	}

	function preferredRemote(): string {
		const names = remotes.map((remote) => remote.name);
		if (names.includes('origin')) return 'origin';
		return names[0] ?? '';
	}

	function setUpstream(branch: BranchEntry): void {
		branchOpen = false;
		if (branch.remote) {
			void act('remote-branch.set-upstream', {
				remote: remoteOf(branch),
				branch: remoteShort(branch),
			});
			return;
		}
		const remote = preferredRemote();
		if (!remote) return;
		void act('branch.set-upstream', { branch: branch.name, remote });
	}

	function unsetUpstream(branch: BranchEntry): void {
		branchOpen = false;
		void act('branch.unset-upstream', { branch: branch.name });
	}

	function openNewBranch(branch: BranchEntry): void {
		branchOpen = false;
		newBranchTarget = {
			base: branch.name,
			name: '',
		};
		newBranchName = branch.remote ? remoteShort(branch) : '';
	}

	function openNewBranchAtHead(): void {
		newBranchTarget = { base: currentBranch || null, name: '' };
		newBranchName = '';
	}

	async function confirmNewBranch(): Promise<void> {
		const target = newBranchTarget;
		const name = newBranchName.trim();
		if (!target || !name || busy) return;
		newBranchTarget = null;
		const params: Record<string, string> = { branch: name };
		if (target.base) params.base = target.base;
		await act('branch.create', params);
	}

	function titleMenuItems(): MenuItem[] {
		return [
			{
				id: 'new-branch',
				label: t('domain.git.view.createBranch'),
				onselect: openNewBranchAtHead,
			},
			{
				id: 'stash',
				label: t('domain.git.view.stashAction'),
				onselect: openStashDialog,
			},
			{
				id: 'open-log',
				label: t('page.ide.openLog'),
				onselect: () => ide.openLog(),
			},
			{
				id: 'view-all-changes',
				label: t('page.ide.viewAllChanges'),
				disabled: !hasLocalChanges,
				onselect: () =>
					ide.openCombinedDiff({ kind: 'uncommitted' }, { conn: panelConn }),
			},
			{
				id: 'repo-manager',
				label: t('page.ide.repoManager'),
				onselect: () => ide.openRepoManager(),
			},
		];
	}

	function openWorktree(branch: BranchEntry): void {
		branchOpen = false;
		const localName = branch.remote ? remoteShort(branch) : branch.name;
		const exists = branches.some((entry) => !entry.remote && entry.name === localName);
		worktreeTarget = {
			branch: localName,
			base: branch.remote ? branch.name : null,
			exists,
		};
		const root = meta?.root ?? '';
		worktreePath = root ? `${root}-${localName}` : '';
	}

	async function confirmWorktree(): Promise<void> {
		const target = worktreeTarget;
		const path = worktreePath.trim();
		if (!target || !path || busy) return;
		worktreeTarget = null;
		if (!target.exists && target.base) {
			const created = await act('branch.create', { branch: target.branch, base: target.base });
			if (created === null) return;
		}
		await act('worktree.add', { path, branch: target.branch });
	}

	function remoteUrlForBranch(branch: BranchEntry): string {
		if (branch.remote) {
			const remoteName = branch.name.includes('/')
				? branch.name.slice(0, branch.name.indexOf('/'))
				: '';
			const match = remotes.find((remote) => remote.name === remoteName);
			if (match?.url) return match.url;
		}
		if (branch.upstream && branch.upstream.includes('/')) {
			const remoteName = branch.upstream.slice(0, branch.upstream.indexOf('/'));
			const match = remotes.find((remote) => remote.name === remoteName);
			if (match?.url) return match.url;
		}
		return remotes.find((remote) => remote.name === 'origin')?.url ?? remotes[0]?.url ?? '';
	}

	function branchWebLink(branch: BranchEntry): string | null {
		const remoteUrl = remoteUrlForBranch(branch);
		const name = branch.remote
			? branch.name.includes('/')
				? branch.name.slice(branch.name.indexOf('/') + 1)
				: branch.name
			: branch.name;
		return branchWebUrl(remoteUrl, name, gitPrefs.forgeMappings);
	}

	async function generateMessage(): Promise<void> {
		if (generatingMessage || busy) return;
		generatingMessage = true;
		try {
			const text = await suggestCommitMessage(panelConn);
			if (text.trim()) message = text.trim();
			else toasts.info(t('domain.git.view.aiEmpty'), t('domain.git.view.aiEmptyDetail'));
		} catch (e) {
			toasts.error(
				t('domain.git.view.aiFailed'),
				e instanceof Error ? e.message : t('domain.git.view.aiFailedDetail'),
			);
		} finally {
			generatingMessage = false;
		}
	}

	function branchMenuItems(branch: BranchEntry): MenuItem[] {
		const items: MenuItem[] = [];
		const webUrl = branchWebLink(branch);
		if (webUrl) {
			items.push({
				id: 'open-web',
				label: t('domain.git.view.openWeb'),
				onselect: () => openWebUrl(webUrl),
			});
			items.push({
				id: 'copy-web',
				label: t('domain.git.view.copyWeb'),
				onselect: () => {
					void copyPlainText(webUrl).then((ok) => {
						if (ok) toasts.success(t('common.copied'));
						else toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
					});
				},
			});
		}
		items.push({
			id: 'copy-name',
			label: t('domain.git.view.branchCopyName'),
			onselect: () => copyBranchName(branch),
		});
		if (!branch.remote) {
			items.push({
				id: 'favorite',
				label: branchPrefs.favorites.includes(branch.name)
					? t('domain.git.view.branchFavoriteRemove')
					: t('domain.git.view.branchFavoriteAdd'),
				onselect: () => toggleFavoriteBranch(branch),
			});
			items.push({
				id: 'trunk',
				label:
					branchPrefs.trunk === branch.name
						? t('domain.git.view.branchTrunkUnpin')
						: t('domain.git.view.branchTrunkPin'),
				onselect: () => toggleTrunkBranch(branch),
			});
			items.push({
				id: 'rename',
				label: t('domain.git.view.branchRename'),
				onselect: () => openRenameBranch(branch),
			});
		}
		if (!branch.current) {
			items.push({
				id: 'checkout',
				label: t('domain.git.view.checkout'),
				onselect: () => checkoutBranch(branch),
			});
		}
		items.push({
			id: 'create',
			label: t('domain.git.view.createFrom'),
			onselect: () => openNewBranch(branch),
		});
		items.push({
			id: 'worktree',
			label: t('domain.git.view.worktreeCheckout'),
			onselect: () => openWorktree(branch),
		});
		if (!branch.current) {
			items.push({
				id: 'merge',
				label: t('domain.git.view.mergeIntoCurrent'),
				onselect: () => mergeBranch(branch),
			});
			items.push({
				id: 'rebase',
				label: t('domain.git.view.rebaseOnto'),
				onselect: () => requestRebase(branch),
			});
		}
		items.push({
			id: 'delete',
			label: t('domain.git.view.deleteBranch'),
			danger: true,
			disabled: branch.current,
			onselect: () => requestDeleteBranch(branch),
		});
		if (!branch.remote) {
			if (branch.upstream) {
				items.push({
					id: 'unset-upstream',
					label: t('domain.git.view.unsetUpstream'),
					onselect: () => unsetUpstream(branch),
				});
			}
			items.push({
				id: 'set-upstream',
				label: t('domain.git.view.setUpstream'),
				disabled: remotes.length === 0,
				onselect: () => setUpstream(branch),
			});
		}
		return items;
	}

	function operationTitle(state: string): string {
		switch (state) {
			case 'merge':
				return t('domain.git.view.operationMerge');
			case 'rebase':
				return t('domain.git.view.operationRebase');
			case 'cherry_pick':
				return t('domain.git.view.operationCherryPick');
			case 'revert':
				return t('domain.git.view.operationRevert');
			default:
				return state;
		}
	}

	function operationActionLabel(id: string): string {
		switch (id) {
			case 'merge.continue':
				return t('domain.git.continueMerge');
			case 'merge.abort':
				return t('domain.git.abortMerge');
			case 'rebase.continue':
				return t('domain.git.continueRebase');
			case 'rebase.skip':
				return t('domain.git.skipRebase');
			case 'rebase.abort':
				return t('domain.git.abortRebase');
			case 'cherry-pick.continue':
				return t('domain.git.continueCherryPick');
			case 'cherry-pick.skip':
				return t('domain.git.skipCherryPick');
			case 'cherry-pick.abort':
				return t('domain.git.abortCherryPick');
			case 'revert.continue':
				return t('domain.git.continueRevert');
			case 'revert.skip':
				return t('domain.git.skipRevert');
			case 'revert.abort':
				return t('domain.git.abortRevert');
			default:
				return id;
		}
	}

	function registryForOperation(): RegistryEntry[] | undefined {
		return undefined;
	}

	const operationActions = $derived.by(() => {
		const state = operation?.state ?? 'none';
		const ids = operationActionIds(state);
		if (ids.length === 0) return [];
		const available = availableOperationActions(state, registryForOperation());
		return available.filter(
			(id) => gitActions.specFor(id, panelConn || undefined)?.available !== false,
		);
	});

	function requestOperationAction(id: string): void {
		if (id.endsWith('.abort') || id.endsWith('.skip')) {
			confirmRequest = {
				title: operationActionLabel(id),
				description: t('domain.git.view.operationConfirmDesc'),
				confirmLabel: operationActionLabel(id),
				action: id,
				params: {},
				danger: true,
			};
			return;
		}
		void act(id, {});
	}

	async function loadMoreCommits(): Promise<void> {
		actionError = null;
		const failure = await ide.loadMoreGitCommits(panelConn);
		if (failure) actionError = failure;
	}

	const latestCommit = $derived(commits[0]);
	const undoParent = $derived(undoCommitTarget(meta, latestCommit));
	const undoReason = $derived.by(() => {
		if (!latestCommit) return t('domain.git.view.undoUnavailable');
		if (meta?.head !== latestCommit.id) return t('domain.git.view.undoHeadMoved');
		if (!latestCommit.parents[0]) return t('domain.git.view.undoRootCommit');
		return '';
	});

	function requestUndoLast(): void {
		if (!undoParent || !latestCommit) return;
		confirmRequest = {
			title: t('domain.git.view.undoLastTitle'),
			description: t('domain.git.view.undoLastDesc', { sha: latestCommit.shortId }),
			confirmLabel: t('domain.git.view.undoLast'),
			action: 'reset.soft',
			params: { commit: undoParent },
			danger: true,
		};
	}

	const modeItems = $derived([
		{ id: 'select', label: t('domain.git.view.modeSelect') },
		{ id: 'index', label: t('domain.git.view.modeIndex') },
	]);

	const pullModeItems = $derived([
		{ id: 'default', label: t('domain.git.view.pullModeDefault') },
		{ id: 'merge', label: t('domain.git.view.pullModeMerge') },
		{ id: 'rebase', label: t('domain.git.view.pullModeRebase') },
		{ id: 'ff-only', label: t('domain.git.view.pullModeFfOnly') },
	]);
</script>

{#snippet branchRow(branch: BranchEntry)}
	<div
		class="group flex items-center gap-1 rounded-md px-1 py-0.5 hover:bg-[hsl(var(--state-hover))]"
	>
		<button
			type="button"
			class="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left text-caption {branch.current
				? 'text-warning'
				: 'text-foreground'}"
			title={branch.subject}
			onclick={() => checkoutBranch(branch)}
		>
			<Icon name="git-branch" size="xs" class="shrink-0 text-muted-foreground" />
			<span class="min-w-0 flex-1 truncate">{branch.name}</span>
			{#if branchPrefs.trunk === branch.name}
				<span class="text-micro text-info">{t('domain.git.view.branchTrunkBadge')}</span>
			{/if}
			{#if branch.current}
				<span class="text-micro text-warning">{t('domain.git.view.current')}</span>
			{/if}
			{#if branch.upstreamGone}
				<span class="text-micro text-destructive">{t('domain.git.view.upstreamGone')}</span>
			{/if}
		</button>
		{#if !branch.remote}
			<IconButton
				icon="star"
				label={branchPrefs.favorites.includes(branch.name)
					? t('domain.git.view.branchFavoriteRemove')
					: t('domain.git.view.branchFavoriteAdd')}
				compact
				iconSize="sm"
				active={branchPrefs.favorites.includes(branch.name)}
				onclick={() => toggleFavoriteBranch(branch)}
			/>
		{/if}
		<DropdownMenu
			items={branchMenuItems(branch)}
			label={t('domain.git.view.branchActions', { branch: branch.name })}
			width="13rem"
		/>
	</div>
{/snippet}

<div bind:this={panelRoot} tabindex="-1" class="flex min-h-0 flex-1 flex-col outline-none">
	<div class="flex items-center gap-1 border-b border-border px-2 py-1">
		<span class="min-w-0 flex-1 truncate text-caption font-medium">
			{t('domain.git.view.title')}
		</span>
		<IconButton
			icon="terminal"
			label={t('page.ide.commandOutput')}
			compact
			iconSize="sm"
			disabled={outputHistory.length === 0}
			onclick={() => (outputOpen = true)}
		/>
		<DropdownMenu items={titleMenuItems()} label={t('domain.git.view.menu')} width="14rem" />
	</div>
	<div class="flex items-center gap-1 border-b border-border px-2 py-1">
		{#if locationItems().length > 0}
			<DropdownMenu
				items={locationItems()}
				label={t('domain.git.view.location')}
				align="left"
				width="16rem"
			>
				{#snippet trigger()}
					<span
						class="flex max-w-32 items-center gap-1 rounded-md px-1 py-0.5 text-caption text-foreground hover:bg-[hsl(var(--state-hover))]"
					>
						<Icon name="folder" size="xs" class="shrink-0 text-muted-foreground" />
						<span class="truncate">{locationName}</span>
					</span>
				{/snippet}
			</DropdownMenu>
		{:else}
			<span class="flex max-w-32 items-center gap-1 text-caption text-foreground">
				<Icon name="folder" size="xs" class="shrink-0 text-muted-foreground" />
				<span class="truncate">{locationName}</span>
			</span>
		{/if}
		<span class="flex-1"></span>
		<button
			type="button"
			class="flex min-w-0 items-center gap-1 rounded-md px-1 py-0.5 text-caption hover:bg-[hsl(var(--state-hover))]"
			title={currentBranch || t('domain.git.view.detached')}
			onclick={() => {
				branchFilter = '';
				branchOpen = true;
			}}
		>
			<Icon name="git-branch" size="xs" class="shrink-0 text-muted-foreground" />
			<span class="max-w-28 truncate">{currentBranch || t('domain.git.view.detached')}</span>
			{#if meta && (meta.ahead > 0 || meta.behind > 0)}
				<span class="shrink-0 tabular-nums text-micro text-muted-foreground">
					{#if meta.ahead > 0}↑{meta.ahead}{/if}
					{#if meta.behind > 0}↓{meta.behind}{/if}
				</span>
			{/if}
		</button>
	</div>

	<div class="flex items-center gap-1 border-b border-border px-2 py-1">
		{#if syncAction === 'publish'}
			<Button
				size="sm"
				variant="outline"
				disabled={busy || !meta}
				onclick={() => void openPush(false)}
			>
				{t('domain.git.view.publish')}
			</Button>
		{:else if syncAction === 'push'}
			<Button
				size="sm"
				variant="outline"
				disabled={busy || !meta}
				onclick={() => void openPush(false)}
			>
				{t('domain.git.view.push')}
			</Button>
		{:else if syncAction === 'pull'}
			<Button size="sm" variant="outline" disabled={busy || !meta} onclick={openPull}>
				{t('domain.git.view.pull')}
			</Button>
		{:else if syncAction === 'sync'}
			<Button
				size="sm"
				variant="outline"
				disabled={busy || !meta}
				onclick={() => (syncDialog = true)}
			>
				{t('domain.git.view.sync')}
			</Button>
		{/if}
		<span class="flex-1"></span>
		{#if busyAction}
			<span class="truncate text-micro text-muted-foreground">{busyAction}</span>
		{/if}
		<DropdownMenu items={syncMenuItems()} label={t('domain.git.view.syncMenu')} width="13rem" />
	</div>

	{#if progressLine}
		<p class="border-b border-border px-2 py-1 text-micro text-muted-foreground">{progressLine}</p>
	{/if}

	{#if trustBlocked && trust}
		<div class="mx-2 mt-2 rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5 text-micro">
			<div class="flex items-center gap-1 font-medium text-warning">
				<Icon name="shield" size="xs" />
				<span class="min-w-0 flex-1 truncate">{t('page.ide.trustRequiredTitle')}</span>
			</div>
			<p class="mt-1 text-muted-foreground">
				{t('page.ide.trustRequiredDesc', { count: trust.items.length })}
			</p>
			{#if trust.items.length > 0}
				<ul class="mt-1 max-h-24 overflow-y-auto font-mono text-micro text-muted-foreground">
					{#each trust.items.slice(0, 6) as item (`${item.kind}:${item.key}`)}
						<li class="truncate" title={item.value}>{item.kind}: {item.key}</li>
					{/each}
				</ul>
			{/if}
			<div class="mt-1 flex flex-wrap gap-1">
				<Button size="sm" variant="outline" disabled={busy} onclick={() => void approveTrust()}>
					{t('page.ide.trustApprove')}
				</Button>
				<Button size="sm" variant="ghost" disabled={busy} onclick={() => void ignoreTrust()}>
					{t('page.ide.trustIgnore')}
				</Button>
			</div>
		</div>
	{/if}

	{#if operation && operation.state !== 'none'}
		<div class="mx-2 mt-2 rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5">
			<div class="flex items-center gap-1 text-caption font-medium text-warning">
				<Icon name="activity" size="xs" />
				<span class="min-w-0 flex-1 truncate">{operationTitle(operation.state)}</span>
				{#if operation.state === 'rebase' && operation.rebaseCurrent !== null && operation.rebaseTotal !== null}
					<span class="text-micro tabular-nums">
						{t('domain.git.view.operationProgress', {
							current: operation.rebaseCurrent,
							total: operation.rebaseTotal,
						})}
					</span>
				{/if}
			</div>
			{#if operationActions.length > 0}
				<div class="mt-1 flex flex-wrap gap-1">
					{#each operationActions as id (id)}
						<Button
							size="sm"
							variant={id.endsWith('.abort') ? 'outline' : 'default'}
							disabled={busy}
							onclick={() => requestOperationAction(id)}
						>
							{operationActionLabel(id)}
						</Button>
					{/each}
				</div>
			{/if}
		</div>
	{/if}

	{#if errorView}
		<div
			class="mx-2 mt-2 rounded-md border border-destructive/40 px-2 py-1 text-micro text-destructive"
		>
			{#if errorView.titleKey}
				<p class="font-medium">{t(errorView.titleKey as never)}</p>
				{#if errorView.guidanceKey}
					<p class="text-muted-foreground">{t(errorView.guidanceKey as never)}</p>
				{/if}
				<details class="mt-1">
					<summary class="cursor-pointer">{t('domain.git.errorDetails')}</summary>
					<p class="mt-1 break-words whitespace-pre-wrap">{errorView.detail}</p>
				</details>
			{:else}
				<p class="break-words whitespace-pre-wrap">{errorView.detail}</p>
			{/if}
			<Button
				size="sm"
				variant="ghost"
				onclick={() => {
					actionError = null;
					void ide.ensureGitSnapshot(panelConn);
					void ide.ensureGitExtras(panelConn, true);
				}}
			>
				{t('common.retry')}
			</Button>
		</div>
	{/if}

	<div class="flex items-center gap-1 border-b border-border px-2 py-1">
		<Segmented
			items={modeItems}
			value={viewMode}
			size="sm"
			class="min-w-0 flex-1 border-b-0"
			onchange={(id) => {
				viewMode = id === 'index' ? 'index' : 'select';
			}}
		/>
		<IconButton
			icon={listLayout === 'tree' ? 'layers' : 'menu'}
			label={listLayout === 'tree'
				? t('domain.git.view.layoutTree')
				: t('domain.git.view.layoutFlat')}
			compact
			disabled={viewMode === 'index'}
			onclick={() => {
				listLayout = listLayout === 'tree' ? 'flat' : 'tree';
			}}
		/>
	</div>

	<div
		class="min-h-0 flex-1 overflow-y-auto pb-2 [scrollbar-gutter:stable]"
		title={t('domain.git.view.keyboardHint')}
	>
		{#if !shard.loaded && shard.loading}
			<p class="px-3 py-2 text-caption text-muted-foreground">{t('common.loading')}</p>
		{:else if !meta && shard.loaded}
			<p class="px-3 py-2 text-caption text-muted-foreground">{t('page.ide.noRepoTitle')}</p>
		{:else}
			{#if unresolved.length > 0}
				<div
					class="mx-2 mt-2 rounded-md border border-destructive/40 px-2 py-1 text-micro text-destructive"
				>
					{t('domain.git.view.conflictCount', { count: unresolved.length })}
				</div>
			{/if}
			{#if skippedScan.length > 0}
				<p class="px-3 pt-1 text-micro text-muted-foreground">
					{t('domain.git.view.conflictScanSkipped', { count: skippedScan.length })}
				</p>
			{/if}

			{#if groups.length === 0}
				<div class="px-3 py-3 text-caption text-muted-foreground">
					{#if meta && meta.ahead > 0 && meta.behind > 0}
						<p>{t('domain.git.view.divergedEmpty', { ahead: meta.ahead, behind: meta.behind })}</p>
					{:else if meta && meta.behind > 0}
						<div class="flex items-center gap-2">
							<span class="min-w-0 flex-1"
								>{t('domain.git.view.behindEmpty', { count: meta.behind })}</span
							>
							<Button size="sm" variant="outline" disabled={busy} onclick={openPull}>
								{t('domain.git.view.pull')}
							</Button>
						</div>
					{:else if meta && meta.ahead > 0}
						<div class="flex items-center gap-2">
							<span class="min-w-0 flex-1"
								>{t('domain.git.view.aheadEmpty', { count: meta.ahead })}</span
							>
							<Button
								size="sm"
								variant="outline"
								disabled={busy}
								onclick={() => void openPush(false)}
							>
								{t('domain.git.view.push')}
							</Button>
						</div>
					{:else if meta && !meta.upstream && meta.head}
						<div class="flex items-center gap-2">
							<span class="min-w-0 flex-1">{t('domain.git.view.noUpstreamEmpty')}</span>
							<Button
								size="sm"
								variant="outline"
								disabled={busy}
								onclick={() => void openPush(false)}
							>
								{t('domain.git.view.publish')}
							</Button>
						</div>
					{:else if meta}
						<p>{t('domain.git.view.clean')}</p>
					{/if}
				</div>
			{:else}
				{#each groups as group (group.id)}
					{@const open = !collapsedGroups.has(group.id)}
					<section class="border-b border-border pb-1">
						<div class="flex items-center gap-1 px-2 pt-1.5">
							<button
								type="button"
								class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
								aria-expanded={open}
								onclick={() => toggleGroup(group.id)}
							>
								<span class="w-3 shrink-0 font-mono">{open ? '▾' : '▸'}</span>
								<span class="min-w-0 flex-1 truncate"
									>{groupLabel(group.id)} · {group.files.length}</span
								>
							</button>
							{#if viewMode === 'select'}
								<Checkbox
									checked={allGroupSelected(group)}
									label={t('domain.git.view.selectGroup')}
									hideLabel
									onchange={(next) => setGroupSelected(group, next)}
								/>
							{:else if group.id === 'staged' || group.id === 'conflicted'}
								<Button
									size="sm"
									variant="ghost"
									disabled={busy}
									onclick={() => void act('unstage.all', {})}
								>
									{t('page.ide.unstageAll')}
								</Button>
							{:else}
								<Button
									size="sm"
									variant="ghost"
									disabled={busy}
									onclick={() => void act('stage.all', {})}
								>
									{t('page.ide.stageAll')}
								</Button>
							{/if}
						</div>
						{#if open}
							{#each changeTreeEntries(group.files, listLayout, collapsedDirs) as entry (entry.kind === 'dir' ? `d:${entry.path}` : `f:${entry.file.path}`)}
								{#if entry.kind === 'dir'}
									<button
										type="button"
										data-git-row={`${group.id}:d:${entry.path}`}
										class="flex w-full cursor-pointer items-center gap-1 rounded-md py-0.5 pr-2 text-left text-caption text-muted-foreground hover:bg-[hsl(var(--state-hover))] {activeRowKey ===
										`${group.id}:d:${entry.path}`
											? 'bg-[hsl(var(--state-hover))]'
											: ''}"
										style="padding-left: {8 + entry.depth * 12}px"
										aria-expanded={!collapsedDirs.has(entry.path)}
										onclick={() => {
											activeRowKey = `${group.id}:d:${entry.path}`;
											toggleDir(entry.path);
										}}
									>
										<span class="w-3 shrink-0 font-mono">
											{collapsedDirs.has(entry.path) ? '▸' : '▾'}
										</span>
										<Icon name="folder" size="xs" class="shrink-0" />
										<span class="min-w-0 flex-1 truncate">{entry.name}</span>
										<span class="text-micro tabular-nums">{entry.fileCount}</span>
									</button>
								{:else}
									{@const file = entry.file}
									{@const letter = displayLetter(file, viewMode, group.id)}
									{@const selected = selectedSet.has(file.path)}
									{@const delta = lineDeltaFor(file, group.id, shard.lineCounts[file.path])}
									{@const untracked = isUntrackedFile(file)}
									{@const conflicted = isConflictedFile(file)}
									{@const displayPath =
										listLayout === 'tree' ? (file.path.split('/').pop() ?? file.path) : file.path}
									<div
										class="group flex items-center gap-1 py-0.5 pr-1 hover:bg-[hsl(var(--state-hover))] {activeRowKey ===
										`${group.id}:f:${file.path}`
											? 'bg-[hsl(var(--state-hover))]'
											: ''}"
										style="padding-left: {8 + entry.depth * 12}px"
									>
										{#if viewMode === 'select'}
											<Checkbox
												checked={selected}
												label={file.path}
												hideLabel
												onchange={() =>
													(selectedPaths = toggleSelectedPath(selectedPaths, file.path))}
											/>
										{/if}
										<button
											type="button"
											data-git-row={`${group.id}:f:${file.path}`}
											class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 text-left text-caption {fileRowClass(
												file,
											)}"
											title={file.path}
											onclick={() => {
												activeRowKey = `${group.id}:f:${file.path}`;
												openChangeDiff(group.id, file);
											}}
										>
											<span class="min-w-0 flex-1 truncate">{displayPath}</span>
											{#if viewMode === 'select' && (partialMap[file.path]?.length ?? 0) > 0}
												<span
													class="shrink-0 text-micro text-info"
													title={t('domain.git.view.partialSelection')}
													aria-label={t('domain.git.view.partialSelection')}>•</span
												>
											{/if}
											{#if gitPrefs.showLineCounts && (delta.additions !== null || delta.deletions !== null)}
												<span class="shrink-0 text-micro tabular-nums">
													{#if delta.additions !== null}
														<span class="text-success">+{delta.additions}</span>
													{/if}
													{#if delta.deletions !== null}
														<span class="text-destructive">-{delta.deletions}</span>
													{/if}
												</span>
											{/if}
											<span
												class="w-4 shrink-0 text-center font-mono text-micro {markerClass(
													letter,
													group.id === 'staged' ? 'staged' : 'unstaged',
												)}"
												title={letter}
											>
												{letter}
											</span>
										</button>
										<span
											class="flex shrink-0 items-center opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
										>
											{#if viewMode === 'index' && !conflicted}
												{#if group.id === 'staged' && hasStaged(file)}
													<IconButton
														icon="minus"
														label={t('page.ide.unstage')}
														compact
														iconSize="sm"
														disabled={busy}
														onclick={() => void act('stage.toggle', { path: file.path })}
													/>
												{:else}
													<IconButton
														icon="plus"
														label={t('page.ide.stage')}
														compact
														iconSize="sm"
														disabled={busy}
														onclick={() => void act('stage.path', { path: file.path })}
													/>
												{/if}
											{/if}
											{#if untracked}
												<IconButton
													icon="eye"
													label={t('domain.git.view.ignore')}
													compact
													iconSize="sm"
													disabled={busy}
													onclick={() => void act('ignore', { path: file.path })}
												/>
											{:else if !conflicted}
												<IconButton
													icon="undo"
													label={t('page.ide.discardChanges')}
													compact
													iconSize="sm"
													disabled={busy}
													onclick={() => requestDiscard(group.id, file)}
												/>
											{/if}
										</span>
									</div>
								{/if}
							{/each}
						{/if}
					</section>
				{/each}
			{/if}

			{#if nestedRoots.length > 0}
				<section class="border-b border-border px-2 py-1.5">
					<p class="text-micro font-medium text-muted-foreground">
						{t('domain.git.view.nestedRoots', { count: nestedRoots.length })}
					</p>
					{#each nestedRoots as root (root)}
						<button
							type="button"
							class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-caption text-muted-foreground hover:bg-[hsl(var(--state-hover))]"
							title={root}
							onclick={() =>
								switchDirectory(root.startsWith('/') ? root : `${meta?.root ?? ''}/${root}`)}
						>
							<Icon name="folder" size="xs" class="shrink-0" />
							<span class="min-w-0 flex-1 truncate">{root}</span>
							<span class="text-micro">{t('domain.git.view.nestedRepo')}</span>
						</button>
					{/each}
				</section>
			{/if}

			{#if worktrees.length > 0}
				<section class="border-b border-border pb-1">
					<div class="flex items-center gap-1 px-2 pt-2 pb-1">
						<button
							type="button"
							class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
							aria-expanded={worktreeOpen}
							onclick={() => (worktreeOpen = !worktreeOpen)}
						>
							<span class="w-3 shrink-0 font-mono">{worktreeOpen ? '▾' : '▸'}</span>
							<span class="min-w-0 flex-1 truncate"
								>{t('domain.git.panelWorktrees')} · {worktrees.length}</span
							>
						</button>
						<IconButton
							icon="refresh"
							label={t('domain.git.view.worktreePrune')}
							compact
							iconSize="sm"
							disabled={busy}
							onclick={requestWorktreePrune}
						/>
					</div>
					{#if worktreeOpen}
						{#each worktrees as worktree (worktree.path)}
							<div class="group flex items-center gap-1 px-3 py-0.5 text-caption">
								<Icon name="folder" size="xs" class="shrink-0 text-muted-foreground" />
								<span class="min-w-0 flex-1 truncate" title={worktree.path}>
									{worktree.branch || t('domain.git.view.detached')} · {worktree.path}
								</span>
								{#if worktree.path === meta?.root}
									<span class="text-micro text-muted-foreground"
										>{t('domain.git.view.current')}</span
									>
								{:else}
									<IconButton
										icon="loop"
										label={t('domain.git.view.worktreeSwitch')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => chooseWorktreeOpen(worktree.path)}
									/>
									<IconButton
										icon="trash"
										label={t('domain.git.view.worktreeRemove')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => requestWorktreeRemove(worktree.path)}
									/>
								{/if}
							</div>
						{/each}
					{/if}
				</section>
			{/if}

			<section class="border-b border-border pb-1">
				<div class="flex items-center gap-1 px-2 pt-2 pb-1">
					<button
						type="button"
						class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
						aria-expanded={stashOpen}
						onclick={() => (stashOpen = !stashOpen)}
					>
						<span class="w-3 shrink-0 font-mono">{stashOpen ? '▾' : '▸'}</span>
						<span class="min-w-0 flex-1 truncate"
							>{t('domain.git.panelStash')} · {stashList.length}</span
						>
					</button>
					<Button size="sm" variant="ghost" disabled={busy} onclick={openStashDialog}>
						{t('domain.git.view.stashAction')}
					</Button>
				</div>
				{#if stashOpen}
					{#if stashGroupList.length === 0}
						<p class="px-3 py-0.5 text-micro text-muted-foreground">
							{t('domain.git.noStashMatch')}
						</p>
					{:else}
						{#each stashGroupList as group (group.branch || '__none__')}
							<p class="px-3 pt-1 text-micro font-medium text-muted-foreground">
								{group.branch || t('domain.git.view.stashBranchUnknown')}
							</p>
							{#each group.entries as entry (entry.id)}
								<div class="group flex items-center gap-1 px-3 py-0.5 text-caption">
									<span
										class="min-w-0 flex-1 truncate"
										title={`${entry.name}${entry.message ? `: ${entry.message}` : ''}`}
									>
										{entry.message || entry.name}
									</span>
									<span
										class="flex shrink-0 items-center opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
									>
										<IconButton
											icon="download"
											label={t('domain.git.view.stashApply')}
											compact
											iconSize="sm"
											disabled={busy}
											onclick={() =>
												void act('stash.apply', {
													index: String(entry.index),
													id: entry.id,
												})}
										/>
										<IconButton
											icon="upload"
											label={t('domain.git.view.stashPop')}
											compact
											iconSize="sm"
											disabled={busy}
											onclick={() =>
												void act('stash.pop', {
													index: String(entry.index),
													id: entry.id,
												})}
										/>
										<IconButton
											icon="trash"
											label={t('domain.git.view.stashDrop')}
											compact
											iconSize="sm"
											disabled={busy}
											onclick={() => requestStashDrop(entry)}
										/>
									</span>
								</div>
							{/each}
						{/each}
					{/if}
				{/if}
			</section>

			{#if gitPrefs.showRecentCommits}
				<section class="pb-1">
					<div class="flex items-center gap-1 px-2 pt-2 pb-1">
						<button
							type="button"
							class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
							aria-expanded={recentOpen}
							onclick={() => (recentOpen = !recentOpen)}
						>
							<span class="w-3 shrink-0 font-mono">{recentOpen ? '▾' : '▸'}</span>
							<span class="min-w-0 flex-1 truncate">{t('domain.git.panelCommits')}</span>
						</button>
					</div>
					{#if recentOpen}
						<div class="flex items-center gap-1 px-3 py-0.5">
							<Button
								size="sm"
								variant="ghost"
								disabled={busy || !undoParent}
								disabledReason={undoReason || undefined}
								onclick={requestUndoLast}
							>
								{t('domain.git.view.undoLast')}
							</Button>
							<span class="flex-1"></span>
							<Button size="sm" variant="ghost" onclick={() => ide.openLog()}>
								{t('page.ide.historyViewAll')}
							</Button>
						</div>
						{#if historyLoading && !historyLoaded}
							<p class="px-3 py-0.5 text-micro text-muted-foreground">{t('common.loading')}</p>
						{:else if commits.length === 0}
							<p class="px-3 py-0.5 text-micro text-muted-foreground">
								{t('page.ide.historyEmpty')}
							</p>
						{:else}
							{#each recentCommits as commit (commit.id)}
								{@const lane = recentLaneById.get(commit.id)}
								{@const badges = commitBadges(commit)}
								<button
									type="button"
									class="flex w-full cursor-pointer items-center gap-1 px-3 py-0.5 text-left text-caption hover:bg-[hsl(var(--state-hover))] {commitRowClass(
										commit,
									)}"
									title={commit.subject}
									onclick={() => ide.openLogAtCommit(commit.id)}
									onmouseenter={(event) => openCommitCard(event, commit)}
									onmouseleave={closeCommitCard}
									onfocus={(event) => openCommitCard(event, commit)}
									onblur={closeCommitCard}
								>
									{#if lane}
										{@const graphWidth = Math.max(12, lane.laneCount * 8)}
										<svg
											class="shrink-0"
											width={graphWidth}
											height="14"
											viewBox="0 0 {graphWidth} 14"
											aria-hidden="true"
										>
											{#each lane.active as active, index (index)}
												{#if active}
													<line
														x1={index * 8 + 4}
														y1="0"
														x2={index * 8 + 4}
														y2="14"
														stroke="currentColor"
														stroke-width="1"
														class={laneTones[index % laneTones.length]}
													/>
												{/if}
											{/each}
											<circle
												cx={lane.lane * 8 + 4}
												cy="7"
												r="3"
												fill="currentColor"
												class={laneTones[lane.lane % laneTones.length]}
											/>
										</svg>
									{/if}
									<span class="shrink-0 font-mono text-micro text-info">{commit.shortId}</span>
									<span class="min-w-0 flex-1 truncate">{commit.subject}</span>
									{#each badges as badge (badge.label)}
										<span class="max-w-20 shrink-0 truncate text-micro {badge.tone}"
											>{badge.label}</span
										>
									{/each}
								</button>
							{/each}
							{#if historyHasMore}
								<Button
									size="sm"
									variant="ghost"
									disabled={historyLoadingMore}
									onclick={() => void loadMoreCommits()}
								>
									{t('domain.git.view.loadMore')}
								</Button>
							{/if}
						{/if}
					{/if}
				</section>
			{/if}
		{/if}
	</div>

	<div class="space-y-2 border-t border-border p-2">
		<div class="flex items-center gap-1">
			<span class="min-w-0 flex-1 text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.view.commitTitle')}
			</span>
			<DropdownMenu
				items={historyMenuItems()}
				label={t('domain.git.view.historyMessages')}
				width="16rem"
			/>
			<DropdownMenu
				items={coAuthorMenuItems()}
				label={t('domain.git.view.coAuthors')}
				width="16rem"
			/>
			{#if gitPrefs.aiCommitMessage}
				<Button
					size="sm"
					variant="ghost"
					disabled={generatingMessage || busy}
					onclick={() => void generateMessage()}
				>
					{generatingMessage ? t('domain.git.view.aiGenerating') : t('domain.git.view.aiMessage')}
				</Button>
			{/if}
		</div>
		<Textarea
			value={message}
			oninput={(event) => {
				message = (event.currentTarget as HTMLTextAreaElement).value;
				templateAutoApplied = false;
				resetMessageHistory();
			}}
			onkeydown={onMessageKeydown}
			placeholder={t('domain.git.view.commitPlaceholder')}
			class="min-h-16"
			aria-label={t('domain.git.view.commitTitle')}
			title={t('domain.git.view.commitHistoryHint')}
		/>
		{#if todoMatches.length > 0}
			<div class="rounded-md border border-warning/40 bg-warning/10 px-2 py-1 text-micro text-warning">
				<div class="flex items-center gap-1">
					<Icon name="alert-triangle" size="xs" />
					<span>{t('domain.git.view.todoWarning', { count: todoMatches.length })}</span>
				</div>
				<ul class="mt-1 max-h-24 overflow-y-auto font-mono text-muted-foreground">
					{#each todoMatches.slice(0, 20) as match (`${match.path}:${match.line}:${match.text}`)}
						<li class="truncate" title={match.text}>
							{match.path}:{match.line} {match.marker}
						</li>
					{/each}
				</ul>
			</div>
		{/if}
		<div class="flex flex-wrap items-center gap-x-3 gap-y-1">
			<Checkbox
				checked={amend}
				disabled={viewMode === 'select' || busy}
				label={t('domain.git.view.amend')}
				title={viewMode === 'select' ? t('domain.git.view.blockedAmend') : undefined}
				onchange={setAmend}
			/>
			<Checkbox
				checked={signoff}
				label={t('domain.git.view.signoff')}
				onchange={(next) => (signoff = next)}
			/>
			<Checkbox
				checked={noVerify}
				label={t('domain.git.view.noVerify')}
				onchange={(next) => (noVerify = next)}
			/>
			<Button
				size="sm"
				variant="ghost"
				disabled={!refs?.messageTemplate}
				disabledReason={!refs?.messageTemplate ? t('domain.git.view.noTemplate') : undefined}
				onclick={applyTemplate}
			>
				{t('domain.git.view.applyTemplate')}
			</Button>
		</div>
		<div class="flex items-center gap-1">
			<Button
				size="sm"
				variant="default"
				disabled={blocker !== null}
				disabledReason={blockerReason(blocker) || undefined}
				onclick={() => void commit(false)}
				class="flex-1"
			>
				{t('domain.git.view.commitButton')}
			</Button>
			<Button
				size="sm"
				variant="outline"
				disabled={blocker !== null}
				disabledReason={blockerReason(blocker) || undefined}
				onclick={() => void commit(true)}
			>
				{t('domain.git.view.commitAndPush')}
			</Button>
		</div>
		{#if blocker}
			<p class="text-micro text-muted-foreground">{blockerReason(blocker)}</p>
		{/if}
	</div>
</div>

{#if commitCard}
	{@const cardCommit = commitCard.commit}
	{@const cardKey = commitCardKey(cardCommit.id)}
	{@const cardFiles = commitFilesCache[cardKey]}
	<div
		class="pointer-events-none fixed z-tooltip w-80 space-y-1 surface-float p-2 text-caption"
		style="left: {commitCard.x}px; top: {commitCard.y}px"
	>
		<p class="font-medium break-words">{cardCommit.subject}</p>
		{#if cardCommit.body}
			<p class="max-h-24 overflow-hidden text-micro whitespace-pre-wrap text-muted-foreground">
				{cardCommit.body}
			</p>
		{/if}
		<p class="text-micro text-muted-foreground">
			{cardCommit.author} · {relativeTimeText(
				cardCommit.authorTimestamp * 1000,
				Date.now(),
				currentLocale(),
			)} · <span class="font-mono text-info">{cardCommit.shortId}</span>
		</p>
		{#if cardFiles}
			<p class="text-micro text-muted-foreground">
				{t('domain.git.view.commitCardFiles', { count: cardFiles.length })}
			</p>
			{#each cardFiles.slice(0, 6) as file (file.path)}
				<p class="truncate text-micro">
					<span class="font-mono text-muted-foreground">{file.status}</span>
					{file.path}
				</p>
			{/each}
		{:else if commitFilesLoading[cardKey]}
			<p class="text-micro text-muted-foreground">{t('domain.git.view.commitCardLoading')}</p>
		{/if}
	</div>
{/if}

<Dialog
	open={branchOpen}
	title={t('domain.git.view.branchPicker')}
	description={t('domain.git.view.branchPickerDesc')}
	width="26rem"
	onclose={() => (branchOpen = false)}
>
	<div class="space-y-2">
		<Input
			value={branchFilter}
			oninput={(event) => (branchFilter = (event.currentTarget as HTMLInputElement).value)}
			placeholder={t('domain.git.filterPlaceholder')}
			size="sm"
		/>
		{#if currentBranchRow}
			<p class="text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.view.current')}
			</p>
			{@render branchRow(currentBranchRow)}
		{/if}
		{#if filteredBranchGroups.favorites.length > 0}
			<p class="text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.view.favorites')}
			</p>
			{#each filteredBranchGroups.favorites as branch (branch.name)}
				{@render branchRow(branch)}
			{/each}
		{/if}
		{#if filteredBranchGroups.recent.length > 0}
			<p class="text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.view.recentBranches')}
			</p>
			{#each filteredBranchGroups.recent as branch (branch.name)}
				{@render branchRow(branch)}
			{/each}
		{/if}
		{#if filteredBranchGroups.local.length > 0}
			<p class="text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.panelBranches')}
			</p>
			{#each filteredBranchGroups.local as branch (branch.name)}
				{@render branchRow(branch)}
			{/each}
		{/if}
		{#if filteredBranchGroups.remote.length > 0}
			<p class="text-micro font-medium text-muted-foreground uppercase">
				{t('domain.git.panelRemoteBranches')}
			</p>
			{#each filteredBranchGroups.remote as branch (branch.name)}
				{@render branchRow(branch)}
			{/each}
		{/if}
		{#if filteredBranchGroups.tags.length > 0}
			<p class="text-micro font-medium text-muted-foreground uppercase">{t('domain.git.tags')}</p>
			{#each filteredBranchGroups.tags as tag (tag.name)}
				<button
					type="button"
					class="flex w-full cursor-pointer items-center gap-1.5 rounded-md px-1 py-0.5 text-left text-caption text-foreground hover:bg-[hsl(var(--state-hover))]"
					title={tag.message}
					onclick={() => {
						branchOpen = false;
						void act('tag.checkout', { tag: tag.name });
					}}
				>
					<Icon name="hash" size="xs" class="shrink-0 text-muted-foreground" />
					<span class="min-w-0 flex-1 truncate">{tag.name}</span>
				</button>
			{/each}
		{/if}
		{#if currentBranchRow === null && filteredBranchGroups.favorites.length === 0 && filteredBranchGroups.recent.length === 0 && filteredBranchGroups.local.length === 0 && filteredBranchGroups.remote.length === 0 && filteredBranchGroups.tags.length === 0}
			<p class="text-caption text-muted-foreground">{t('domain.git.noBranchesMatch')}</p>
		{/if}
	</div>
</Dialog>

<Dialog
	open={confirmRequest !== null}
	title={confirmRequest?.title ?? ''}
	description={confirmRequest?.description}
	onclose={() => (confirmRequest = null)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (confirmRequest = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant={confirmRequest?.danger ? 'destructive' : 'default'}
			disabled={busy}
			onclick={() => void confirmAction()}
		>
			{confirmRequest?.confirmLabel ?? t('common.confirm')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={newBranchTarget !== null}
	title={t('domain.git.view.newBranchTitle')}
	description={newBranchTarget
		? newBranchTarget.base
			? t('domain.git.view.newBranchDesc', { base: newBranchTarget.base })
			: t('domain.git.view.newBranchDescHead')
		: ''}
	onclose={() => (newBranchTarget = null)}
>
	<Input
		value={newBranchName}
		oninput={(event) => (newBranchName = (event.currentTarget as HTMLInputElement).value)}
		placeholder={t('domain.git.view.newBranchPlaceholder')}
	/>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (newBranchTarget = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="default"
			disabled={busy || newBranchName.trim() === ''}
			onclick={() => void confirmNewBranch()}
		>
			{t('domain.git.view.createBranch')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={renameBranchTarget !== null}
	title={t('domain.git.view.branchRenameTitle')}
	description={renameBranchTarget
		? t('domain.git.view.branchRenameDesc', { branch: renameBranchTarget.from })
		: ''}
	onclose={() => (renameBranchTarget = null)}
>
	<Input
		value={renameBranchTarget?.name ?? ''}
		oninput={(event) => {
			if (renameBranchTarget) {
				renameBranchTarget = {
					...renameBranchTarget,
					name: (event.currentTarget as HTMLInputElement).value,
				};
			}
		}}
		placeholder={t('domain.git.view.branchRenamePlaceholder')}
	/>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (renameBranchTarget = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="default"
			disabled={busy ||
				!renameBranchTarget ||
				renameBranchTarget.name.trim() === '' ||
				renameBranchTarget.name.trim() === renameBranchTarget.from}
			onclick={() => void confirmRenameBranch()}
		>
			{t('domain.git.view.branchRename')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={dirtyCheckout !== null}
	title={t('domain.git.view.dirtyCheckoutTitle')}
	description={dirtyCheckout
		? t('domain.git.view.dirtyCheckoutDesc', { branch: dirtyCheckout.branch.name })
		: ''}
	onclose={() => (dirtyCheckout = null)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (dirtyCheckout = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="outline"
			disabled={busy}
			onclick={() => {
				if (dirtyCheckout) void performCheckout(dirtyCheckout.branch, false);
			}}
		>
			{t('domain.git.view.checkoutCarry')}
		</Button>
		<Button
			size="sm"
			variant="default"
			disabled={busy}
			onclick={() => {
				if (dirtyCheckout) void performCheckout(dirtyCheckout.branch, true);
			}}
		>
			{t('domain.git.view.checkoutStash')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={worktreeTarget !== null}
	title={t('domain.git.view.worktreeCheckoutTitle')}
	description={worktreeTarget
		? t('domain.git.view.worktreeCheckoutDesc', { branch: worktreeTarget.branch })
		: ''}
	onclose={() => (worktreeTarget = null)}
>
	<Input
		value={worktreePath}
		oninput={(event) => (worktreePath = (event.currentTarget as HTMLInputElement).value)}
		label={t('domain.git.view.worktreePath')}
		placeholder={t('domain.git.view.worktreePathPlaceholder')}
	/>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (worktreeTarget = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="default"
			disabled={busy || worktreePath.trim() === ''}
			onclick={() => void confirmWorktree()}
		>
			{t('domain.git.view.worktreeCheckout')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={worktreeChoice !== null}
	title={t('domain.git.view.worktreeOpenTitle')}
	description={worktreeChoice
		? t('domain.git.view.worktreeOpenDesc', { path: worktreeChoice })
		: ''}
	onclose={() => (worktreeChoice = null)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (worktreeChoice = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="outline"
			onclick={() => {
				const path = worktreeChoice;
				worktreeChoice = null;
				if (path) void applyWorktreeOpen(path, 'connection');
			}}
		>
			{t('domain.git.view.worktreeOpenConnection')}
		</Button>
		<Button
			size="sm"
			variant="default"
			onclick={() => {
				const path = worktreeChoice;
				worktreeChoice = null;
				if (path) void applyWorktreeOpen(path, 'replace');
			}}
		>
			{t('domain.git.view.worktreeOpenReplace')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={pushDialog !== null}
	title={pushDialog?.action === 'push.force'
		? t('domain.git.view.forcePushTitle')
		: t('domain.git.view.pushTitle')}
	description={pushDialog
		? t('domain.git.view.pushDesc', { target: `${pushDialog.remote}/${pushDialog.branch}` })
		: ''}
	onclose={() => (pushDialog = null)}
>
	{#if pushDialog}
		<div class="space-y-2">
			{#if pushDialog.upstreamRewritten}
				<div class="rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5 text-micro text-warning">
					{t('domain.git.view.upstreamRewrittenWarning')}
				</div>
				<Checkbox
					checked={pushAck}
					label={t('domain.git.view.upstreamRewrittenAck')}
					onchange={(next) => (pushAck = next)}
				/>
			{/if}
			{#if pushDialog.loading}
				<p class="text-caption text-muted-foreground">{t('domain.git.view.pushPreviewLoading')}</p>
			{:else if pushDialog.previewError}
				<p class="text-micro text-muted-foreground">
					{t('domain.git.view.pushPreviewError', { message: pushDialog.previewError })}
				</p>
			{:else if pushDialog.preview.length === 0}
				<p class="text-caption text-muted-foreground">{t('domain.git.view.pushNoCommits')}</p>
			{:else}
				<p class="text-micro text-muted-foreground">
					{t('domain.git.view.pushPreviewCount', { count: pushDialog.preview.length })}
				</p>
				<div class="max-h-48 overflow-y-auto rounded-md border border-border">
					{#each pushDialog.preview as commit (commit.id)}
						<div class="flex items-center gap-2 px-2 py-1 text-caption">
							<span class="shrink-0 font-mono text-micro text-info">{commit.shortId}</span>
							<span class="min-w-0 flex-1 truncate">{commit.subject}</span>
						</div>
					{/each}
				</div>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (pushDialog = null)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant={pushDialog?.action === 'push.force' ? 'destructive' : 'default'}
			disabled={busy || (Boolean(pushDialog?.upstreamRewritten) && !pushAck)}
			onclick={() => void confirmPush()}
		>
			{pushDialog?.action === 'push.force'
				? t('domain.git.view.forcePush')
				: t('domain.git.view.push')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={pullDialog}
	title={t('domain.git.view.pullTitle')}
	description={t('domain.git.view.pullDesc', {
		target: `${pushRemote}/${pushBranch || 'HEAD'}`,
	})}
	onclose={() => (pullDialog = false)}
>
	<div class="space-y-3">
		<Segmented
			items={pullModeItems}
			value={pullMode}
			size="sm"
			onchange={(id) => {
				pullMode = id as 'default' | 'merge' | 'rebase' | 'ff-only';
				if (pullMode === 'ff-only') pullAutostash = false;
			}}
		/>
		<Checkbox
			checked={pullAutostash}
			disabled={pullMode === 'ff-only'}
			label={t('domain.git.view.autostash')}
			title={pullMode === 'ff-only' ? t('domain.git.view.autostashFfConflict') : undefined}
			onchange={(next) => (pullAutostash = next)}
		/>
	</div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (pullDialog = false)}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="default" disabled={busy} onclick={() => void confirmPull()}>
			{t('domain.git.view.pull')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={syncDialog}
	title={t('domain.git.view.syncTitle')}
	description={t('domain.git.view.syncDesc', {
		ahead: meta?.ahead ?? 0,
		behind: meta?.behind ?? 0,
	})}
	onclose={() => (syncDialog = false)}
>
	<p class="text-caption text-muted-foreground">{t('domain.git.view.syncGuidance')}</p>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (syncDialog = false)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="outline"
			onclick={() => {
				syncDialog = false;
				openPull();
			}}
		>
			{t('domain.git.view.pull')}
		</Button>
		<Button
			size="sm"
			variant="default"
			onclick={() => {
				syncDialog = false;
				void openPush(false);
			}}
		>
			{t('domain.git.view.push')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={stashDialogOpen}
	title={t('domain.git.view.stashTitle')}
	onclose={() => (stashDialogOpen = false)}
>
	<div class="space-y-3">
		<Input
			value={stashMessage}
			oninput={(event) => (stashMessage = (event.currentTarget as HTMLInputElement).value)}
			label={t('domain.git.view.stashMessage')}
			placeholder={t('domain.git.view.stashMessagePlaceholder')}
		/>
		<Checkbox
			checked={stashIncludeUntracked}
			disabled={viewMode === 'select' && stashSelectedOnly}
			label={t('domain.git.view.stashIncludeUntracked')}
			onchange={(next) => (stashIncludeUntracked = next)}
		/>
		<Checkbox
			checked={stashSelectedOnly}
			disabled={selectedPaths.length === 0}
			label={t('domain.git.view.stashSelected')}
			title={selectedPaths.length === 0
				? t('domain.git.view.stashSelectedNeedsSelection')
				: undefined}
			onchange={(next) => (stashSelectedOnly = next)}
		/>
	</div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (stashDialogOpen = false)}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="default" disabled={busy} onclick={() => void confirmStash()}>
			{t('domain.git.view.stashAction')}
		</Button>
	{/snippet}
</Dialog>

<Dialog
	open={outputOpen}
	title={t('page.ide.commandOutput')}
	onclose={() => (outputOpen = false)}
>
	<div class="max-h-80 space-y-2 overflow-y-auto">
		{#if outputHistory.length === 0}
			<p class="text-caption text-muted-foreground">{t('page.ide.commandOutputEmpty')}</p>
		{:else}
			{#each [...outputHistory].reverse() as entry (`${entry.timestamp}:${entry.action}`)}
				<div class="rounded-md border border-border">
					<div class="flex items-center gap-2 border-b border-border bg-muted/30 px-2 py-1 text-micro">
						<span class="font-mono text-info">{entry.action}</span>
						<span class="min-w-0 flex-1 truncate">{entry.message}</span>
					</div>
					<pre class="max-h-40 overflow-auto p-2 font-mono text-micro whitespace-pre-wrap">{entry.output ||
							entry.echo}</pre>
				</div>
			{/each}
		{/if}
	</div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (outputOpen = false)}>
			{t('common.close')}
		</Button>
	{/snippet}
</Dialog>
