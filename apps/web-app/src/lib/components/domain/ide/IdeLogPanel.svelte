<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import DropdownMenu, { type MenuItem } from '#lib/ui/components/DropdownMenu.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import { ide, type IdeConn, type IdeLogDoc } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import {
		buildFileHistoryQuery,
		buildLogQuery,
		committedByOther,
		DEFAULT_LOG_FILTERS,
		LOG_PAGE_SIZE,
		orderSelectedForBatch,
		parseLineRange,
		refBadges,
		type LogFilters,
		type RefBadge,
	} from '#lib/git/log';
	import { assignGraphLanes } from '#lib/git/graph';
	import { commitWebUrl, openWebUrl } from '#lib/git/links';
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
	import { t } from '#lib/i18n';

	interface DocData {
		commits: CommitEntry[];
		hasMore: boolean;
		loading: boolean;
		loadingMore: boolean;
		error: string | null;
		selected: string[];
		detailFiles: CommitFileEntry[];
		detailLoading: boolean;
		pin: string;
		lineRange: string;
	}

	function emptyDoc(): DocData {
		return {
			commits: [],
			hasMore: false,
			loading: false,
			loadingMore: false,
			error: null,
			selected: [],
			detailFiles: [],
			detailLoading: false,
			pin: '',
			lineRange: '',
		};
	}

	const activeDoc = $derived(
		ide.logDocs.find((doc) => doc.id === ide.logActiveId) ?? ide.logDocs[0],
	);
	const activeKind = $derived(activeDoc?.kind ?? 'main');

	let docs = $state<Record<string, DocData>>({});
	let filters = $state<Record<string, LogFilters>>({});
	let refsByConn = $state<Record<string, RefsSummary | null>>({});
	let refsLoading = $state<Record<string, boolean>>({});
	let collapsedGroups = $state<Record<string, boolean>>({});
	let maximizedHeight = $state(480);
	const seqByDoc: Record<string, number> = {};

	function dataFor(id: string): DocData {
		return docs[id] ?? emptyDoc();
	}

	function filtersFor(id: string): LogFilters {
		return filters[id] ?? DEFAULT_LOG_FILTERS;
	}

	function patchDoc(id: string, patch: Partial<DocData>): void {
		docs = { ...docs, [id]: { ...dataFor(id), ...patch } };
	}

	function patchFilters(id: string, patch: Partial<LogFilters>): void {
		filters = { ...filters, [id]: { ...filtersFor(id), ...patch } };
	}

	async function loadRefs(conn: string): Promise<void> {
		if (refsLoading[conn]) return;
		if (refsByConn[conn] !== undefined) return;
		refsLoading = { ...refsLoading, [conn]: true };
		try {
			const summary = await getRefsSummary(conn || undefined);
			refsByConn = { ...refsByConn, [conn]: summary };
		} catch {
			refsByConn = { ...refsByConn, [conn]: null };
		} finally {
			refsLoading = { ...refsLoading, [conn]: false };
		}
	}

	async function loadDetail(doc: IdeLogDoc, commitId: string): Promise<void> {
		if (!commitId) {
			patchDoc(doc.id, { detailFiles: [], detailLoading: false });
			return;
		}
		patchDoc(doc.id, { detailLoading: true, detailFiles: [] });
		try {
			const files = await getCommitFiles(commitId, doc.conn || undefined);
			const current = dataFor(doc.id);
			if (!current.selected.includes(commitId)) return;
			patchDoc(doc.id, { detailFiles: files, detailLoading: false });
		} catch (e) {
			if (!dataFor(doc.id).selected.includes(commitId)) return;
			patchDoc(doc.id, {
				detailFiles: [],
				detailLoading: false,
				error: e instanceof Error ? e.message : String(e),
			});
		}
	}

	async function loadDoc(doc: IdeLogDoc, append = false): Promise<void> {
		const seq = (seqByDoc[doc.id] ?? 0) + 1;
		seqByDoc[doc.id] = seq;
		const current = dataFor(doc.id);
		const offset = append ? current.commits.length : 0;
		patchDoc(doc.id, append ? { loadingMore: true, error: null } : { loading: true, error: null });
		try {
			let rows: CommitEntry[];
			if (doc.kind === 'file') {
				const range = parseLineRange(dataFor(doc.id).lineRange);
				rows = await listCommits(
					buildFileHistoryQuery(doc.path ?? '', offset, LOG_PAGE_SIZE, range?.start, range?.end),
					doc.conn || undefined,
				);
			} else {
				rows = await listCommits(
					buildLogQuery(filtersFor(doc.id), offset, LOG_PAGE_SIZE, dataFor(doc.id).pin),
					doc.conn || undefined,
				);
			}
			if (seqByDoc[doc.id] !== seq) return;
			const merged = append ? [...dataFor(doc.id).commits, ...rows] : rows;
			const hadSelection = dataFor(doc.id).selected;
			const kept = hadSelection.filter((id) => merged.some((row) => row.id === id));
			const nextSelected = kept.length > 0 ? kept : merged[0] ? [merged[0].id] : [];
			patchDoc(doc.id, {
				commits: merged,
				hasMore: rows.length >= LOG_PAGE_SIZE,
				loading: false,
				loadingMore: false,
				selected: nextSelected,
			});
			const head = nextSelected[nextSelected.length - 1];
			if (!append || !kept.includes(head ?? '')) {
				if (head) await loadDetail(doc, head);
				else patchDoc(doc.id, { detailFiles: [], detailLoading: false });
			}
		} catch (e) {
			if (seqByDoc[doc.id] !== seq) return;
			patchDoc(doc.id, {
				loading: false,
				loadingMore: false,
				error: e instanceof Error ? e.message : String(e),
			});
		}
	}

	let reloadTimer: ReturnType<typeof setTimeout> | null = null;

	function scheduleReload(immediate = false): void {
		const doc = activeDoc;
		if (!doc) return;
		if (reloadTimer) clearTimeout(reloadTimer);
		if (immediate) {
			void loadDoc(doc);
			return;
		}
		reloadTimer = setTimeout(() => {
			reloadTimer = null;
			void loadDoc(doc);
		}, 200);
	}

	// Load whatever document becomes active and refresh when the connection
	// shard version moves (external commits, terminal actions).
	let loadedDocKey = '';
	let loadedVersion = -1;
	$effect(() => {
		const doc = activeDoc;
		if (!ide.logOpen || !doc) return;
		const conn = doc.conn || ide.mainDir();
		const version = ide.gitVersion(conn);
		const key = `${doc.id}\n${conn}`;
		void loadRefs(conn);
		if (key === loadedDocKey && version === loadedVersion) return;
		const docChanged = key !== loadedDocKey;
		loadedDocKey = key;
		loadedVersion = version;
		if (docChanged || dataFor(doc.id).commits.length === 0) void loadDoc(doc);
	});

	// External "open at commit" requests select the commit once it is loaded.
	$effect(() => {
		const target = ide.logTargetCommit;
		const doc = activeDoc;
		if (!target || !doc || doc.kind !== 'main') return;
		const hit = dataFor(doc.id).commits.find((commit) => commit.id.startsWith(target));
		if (hit) {
			ide.consumeLogTarget();
			patchDoc(doc.id, { selected: [hit.id] });
			void loadDetail(doc, hit.id);
		} else if (!dataFor(doc.id).loading) {
			ide.consumeLogTarget();
			patchDoc(doc.id, { pin: target });
			void loadDoc(doc);
		}
	});

	onMount(() => {
		function refreshMaximized(): void {
			if (typeof window === 'undefined') return;
			maximizedHeight = Math.min(640, Math.max(240, Math.round(window.innerHeight * 0.55)));
		}
		refreshMaximized();
		if (typeof window !== 'undefined') {
			window.addEventListener('resize', refreshMaximized);
			return () => window.removeEventListener('resize', refreshMaximized);
		}
	});

	const activeData = $derived(activeDoc ? dataFor(activeDoc.id) : emptyDoc());
	const activeFilters = $derived(activeDoc ? filtersFor(activeDoc.id) : DEFAULT_LOG_FILTERS);
	const activeRefs = $derived(activeDoc ? refsByConn[activeDoc.conn || ide.mainDir()] : undefined);
	const graph = $derived(
		assignGraphLanes(
			activeData.commits.map((commit) => ({ id: commit.id, parents: commit.parents ?? [] })),
		).rows,
	);
	const selectedCommit = $derived.by(() => {
		const ids = activeData.selected;
		const last = ids[ids.length - 1];
		return activeData.commits.find((commit) => commit.id === last) ?? null;
	});

	let listEl: HTMLDivElement | undefined = $state();
	let commitDialog = $state<{ kind: 'branch' | 'tag'; commit: CommitEntry; name: string } | null>(
		null,
	);

	function openCommitDialog(kind: 'branch' | 'tag', commit: CommitEntry): void {
		const prefix = kind === 'branch' ? 'branch' : 'tag';
		commitDialog = { kind, commit, name: `${prefix}-${commit.shortId}` };
	}

	async function confirmCommitDialog(): Promise<void> {
		const dialog = commitDialog;
		if (!dialog) return;
		const name = dialog.name.trim();
		if (!name) return;
		commitDialog = null;
		if (dialog.kind === 'branch') {
			await runCommitAction('commit.to-branch', { commit: dialog.commit.id, branch: name });
		} else {
			await runCommitAction('commit.to-tag', { commit: dialog.commit.id, tag: name });
		}
	}

	function docTitle(doc: IdeLogDoc): string {
		if (doc.kind === 'main') return t('domain.git.log.mainTitle');
		return fileNameOf(doc.path ?? '');
	}

	function selectRow(doc: IdeLogDoc, commit: CommitEntry, event: MouseEvent): void {
		const current = dataFor(doc.id);
		if (event.shiftKey && current.selected.length > 0) {
			const anchor = current.selected[current.selected.length - 1];
			const ids = current.commits.map((row) => row.id);
			const from = ids.indexOf(anchor ?? '');
			const to = ids.indexOf(commit.id);
			if (from >= 0 && to >= 0) {
				const range = ids.slice(Math.min(from, to), Math.max(from, to) + 1);
				patchDoc(doc.id, { selected: range });
				void loadDetail(doc, commit.id);
				return;
			}
		}
		if (event.metaKey || event.ctrlKey) {
			const next = current.selected.includes(commit.id)
				? current.selected.filter((id) => id !== commit.id)
				: [...current.selected, commit.id];
			patchDoc(doc.id, { selected: next });
			void loadDetail(doc, next[next.length - 1] ?? '');
			return;
		}
		patchDoc(doc.id, { selected: [commit.id] });
		void loadDetail(doc, commit.id);
	}

	function onRowKeydown(doc: IdeLogDoc, event: KeyboardEvent): void {
		if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp' && event.key !== 'Enter') return;
		const data = dataFor(doc.id);
		if (data.commits.length === 0) return;
		event.preventDefault();
		const index = Math.max(
			0,
			data.commits.findIndex((row) => row.id === data.selected[data.selected.length - 1]),
		);
		if (event.key === 'Enter') {
			if (selectedCommit) void openCommitFirstFile(selectedCommit);
			return;
		}
		const nextIndex =
			event.key === 'ArrowDown'
				? Math.min(data.commits.length - 1, index + 1)
				: Math.max(0, index - 1);
		const next = data.commits[nextIndex];
		if (!next) return;
		patchDoc(doc.id, { selected: [next.id] });
		void loadDetail(doc, next.id);
	}

	function diffTargetFor(commit: CommitEntry, path: string) {
		return {
			path,
			base: {
				kind: 'commit' as const,
				commit: commit.id,
				parent: commit.parents[0] ?? EMPTY_TREE_SHA,
			},
			conn: activeDoc?.conn || ide.mainDir() || undefined,
		};
	}

	async function openCommitFirstFile(commit: CommitEntry): Promise<void> {
		const files = activeData.detailFiles;
		if (files.length === 0) return;
		ide.openDiff(diffTargetFor(commit, files[0]!.path));
	}

	function openFileDiff(commit: CommitEntry, path: string): void {
		ide.openDiff(diffTargetFor(commit, path));
	}

	function badgeTone(kind: RefBadge['kind']): 'neutral' | 'warning' | 'danger' {
		if (kind === 'head') return 'warning';
		return 'neutral';
	}

	function relativeLabel(timestamp: number): string {
		const seconds = timestamp > 1e12 ? Math.floor(timestamp / 1000) : timestamp;
		if (!seconds) return '';
		const date = new Date(seconds * 1000);
		return date.toLocaleDateString();
	}

	function absoluteLabel(timestamp: number): string {
		const seconds = timestamp > 1e12 ? Math.floor(timestamp / 1000) : timestamp;
		if (!seconds) return '';
		return new Date(seconds * 1000).toLocaleString();
	}

	function branchGroups(): {
		recent: BranchEntry[];
		local: BranchEntry[];
		remote: BranchEntry[];
		tags: TagEntry[];
	} {
		const refs = activeRefs;
		if (!refs) return { recent: [], local: [], remote: [], tags: [] };
		const byName = new Map(refs.branches.map((branch) => [branch.name, branch]));
		const recent: BranchEntry[] = [];
		const seen = new Set<string>();
		for (const name of refs.recentBranches) {
			const branch = byName.get(name);
			if (!branch || seen.has(name)) continue;
			seen.add(name);
			recent.push(branch);
		}
		const local = refs.branches.filter((branch) => !branch.remote && !seen.has(branch.name));
		const remote = refs.branches.filter((branch) => branch.remote);
		return { recent, local, remote, tags: refs.tags };
	}

	const groups = $derived(branchGroups());

	function toggleBranchFilter(name: string): void {
		const doc = activeDoc;
		if (!doc) return;
		const current = filtersFor(doc.id).branch;
		patchFilters(doc.id, { branch: current === name ? '' : name });
		scheduleReload();
	}

	function isGroupCollapsed(name: string): boolean {
		return collapsedGroups[name] === true;
	}

	function toggleGroup(name: string): void {
		collapsedGroups = { ...collapsedGroups, [name]: !isGroupCollapsed(name) };
	}

	async function copyText(value: string, okKey = 'common.copied'): Promise<void> {
		const ok = await copyPlainText(value);
		if (ok) toasts.success(t(okKey as never));
		else toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
	}

	async function runCommitAction(action: string, params: Record<string, string>): Promise<void> {
		const doc = activeDoc;
		if (!doc || gitActions.busyFor(doc.conn || undefined)) return;
		try {
			await gitActions.runGitAction({
				action,
				params,
				directory: doc.conn || undefined,
			});
			toasts.success(t('domain.git.actionSucceeded'), action);
			const current = dataFor(doc.id);
			patchDoc(doc.id, { loading: false });
			void loadDoc(doc);
			if (current.selected.length > 0) {
				const head = current.commits.find(
					(commit) => commit.id === current.selected[current.selected.length - 1],
				);
				if (head) void loadDetail(doc, head.id);
			}
		} catch (e) {
			patchDoc(doc.id, {
				error: e instanceof Error ? e.message : String(e),
			});
		}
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
		void runCommitAction(action, { commits: ordered.join(',') });
	}

	async function copyCommitPatch(commit: CommitEntry): Promise<void> {
		const doc = activeDoc;
		if (!doc) return;
		try {
			const rows = await getDiffRange(
				commit.parents[0] ?? EMPTY_TREE_SHA,
				commit.id,
				undefined,
				doc.conn || undefined,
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

	function commitWebLink(commit: CommitEntry): string | null {
		const remotes = activeRefs?.remotes ?? [];
		const remoteUrl =
			remotes.find((remote) => remote.name === 'origin')?.url ??
			remotes.find((remote) => remote.name === 'upstream')?.url ??
			remotes[0]?.url ??
			'';
		return commitWebUrl(remoteUrl, commit.id, gitPrefs.forgeMappings);
	}

	function commitMenuItems(commit: CommitEntry): MenuItem[] {
		const items: MenuItem[] = [];
		const subject = commit.subject.slice(0, 32);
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
		items.push({
			id: 'checkout',
			label: t('domain.git.log.checkoutCommit'),
			onselect: () => {
				if (commit.refs.localBranches[0]) {
					void runCommitAction('branch.checkout', { branch: commit.refs.localBranches[0] });
				} else {
					void copyText(commit.id);
				}
			},
		});
		items.push({
			id: 'new-branch',
			label: t('domain.git.log.branchFromCommit'),
			onselect: () => openCommitDialog('branch', commit),
		});
		items.push({
			id: 'tag',
			label: t('domain.git.log.tagCommit'),
			onselect: () => openCommitDialog('tag', commit),
		});
		items.push({
			id: 'cherry-pick',
			label: t('domain.git.log.cherryPick'),
			onselect: () => void runCommitAction('commit.cherry-pick', { commit: commit.id }),
		});
		items.push({
			id: 'revert',
			label: t('domain.git.log.revert'),
			danger: true,
			onselect: () => void runCommitAction('commit.revert', { commit: commit.id }),
		});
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
		const label = `${t('domain.git.log.commitActions')} ${commit.shortId} ${subject}`;
		return items;
	}

	function pinTo(commitId: string): void {
		const doc = activeDoc;
		if (!doc) return;
		patchDoc(doc.id, { pin: commitId });
		void loadDoc(doc);
	}

	function onListKeydown(event: KeyboardEvent): void {
		const doc = activeDoc;
		if (!doc || !selectedCommit) return;
		if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Enter') {
			onRowKeydown(doc, event);
		}
	}

	function resizeBy(delta: number): void {
		ide.setLogHeight(ide.logHeight + delta);
	}

	function formatStatus(status: string): string {
		return status.slice(0, 1) || '?';
	}

	let height = $derived(ide.logMaximized ? maximizedHeight : ide.logHeight);
</script>

<div class="flex min-h-0 flex-col bg-card">
	<div class="flex items-center gap-1 px-3 pt-1">
		<ResizeHandle
			label={t('page.ide.resizeLogPanel')}
			step={24}
			disabled={ide.logMaximized}
			class="flex-1 py-1 text-muted-foreground hover:text-foreground"
			pillClass="h-1 w-16 bg-border"
			onResize={resizeBy}
			onReset={() => ide.resetLogHeight()}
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
	<div class="flex min-h-0 items-center gap-1 border-b border-border px-3 pb-1">
		{#each ide.logDocs as doc (doc.id)}
			<div
				class="flex min-w-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-caption {doc.id ===
				ide.logActiveId
					? 'bg-[hsl(var(--state-selected))] text-foreground'
					: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			>
				<button
					type="button"
					class="flex min-w-0 cursor-pointer items-center gap-1"
					title={doc.kind === 'file' ? doc.path : t('domain.git.log.mainTitle')}
					onclick={() => ide.setLogActive(doc.id)}
				>
					<Icon name={doc.kind === 'main' ? 'git-commit' : 'history'} size="xs" class="shrink-0" />
					<span class="max-w-40 truncate">{docTitle(doc)}</span>
				</button>
				{#if doc.kind === 'file'}
					<button
						type="button"
						class="cursor-pointer rounded p-0.5 hover:text-foreground"
						aria-label={t('common.close')}
						onclick={() => ide.closeLogDoc(doc.id)}
					>
						<Icon name="x" size="xs" />
					</button>
				{/if}
			</div>
		{/each}
		<span class="flex-1"></span>
		<IconButton
			icon="refresh"
			label={t('common.refresh')}
			compact
			variant="ghost"
			onclick={() => activeDoc && void loadDoc(activeDoc)}
		/>
	</div>

	<div class="flex min-h-0 overflow-hidden" style="height: {height}px">
		{#if activeKind === 'main'}
			<aside class="flex w-48 shrink-0 flex-col overflow-y-auto border-r border-border p-1">
				{#if activeRefs === undefined}
					<p class="px-1 py-1 text-micro text-muted-foreground">{t('common.loading')}</p>
				{:else if activeRefs === null}
					<p class="px-1 py-1 text-micro text-muted-foreground">
						{t('domain.git.log.refsUnavailable')}
					</p>
				{:else}
					{#each [{ key: 'recent', label: t('domain.git.log.groupRecent'), rows: groups.recent }, { key: 'local', label: t('domain.git.log.groupLocal'), rows: groups.local }, { key: 'remote', label: t('domain.git.log.groupRemote'), rows: groups.remote }] as group (group.key)}
						<div class="mb-1">
							<button
								type="button"
								class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro uppercase tracking-wide text-muted-foreground hover:bg-[hsl(var(--state-hover))]"
								onclick={() => toggleGroup(group.key)}
							>
								<Icon
									name={isGroupCollapsed(group.key) ? 'chevron-right' : 'chevron-down'}
									size="xs"
								/>
								<span>{group.label}</span>
								<span class="ml-auto tabular-nums">{group.rows.length}</span>
							</button>
							{#if !isGroupCollapsed(group.key)}
								{#each group.rows as branch (branch.name)}
									<button
										type="button"
										class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-caption hover:bg-[hsl(var(--state-hover))] {activeFilters.branch ===
										branch.name
											? 'bg-[hsl(var(--state-selected))] font-medium'
											: ''}"
										title={branch.upstream ?? branch.subject}
										onclick={() => toggleBranchFilter(branch.name)}
									>
										<Icon name="git-branch" size="xs" class="shrink-0 text-muted-foreground" />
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
								{/each}
							{/if}
						</div>
					{/each}
					{#if groups.tags.length > 0}
						<div class="mb-1">
							<button
								type="button"
								class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro uppercase tracking-wide text-muted-foreground hover:bg-[hsl(var(--state-hover))]"
								onclick={() => toggleGroup('tags')}
							>
								<Icon
									name={isGroupCollapsed('tags') ? 'chevron-right' : 'chevron-down'}
									size="xs"
								/>
								<span>{t('domain.git.log.groupTags')}</span>
								<span class="ml-auto tabular-nums">{groups.tags.length}</span>
							</button>
							{#if !isGroupCollapsed('tags')}
								{#each groups.tags as tag (tag.name)}
									<button
										type="button"
										class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-caption hover:bg-[hsl(var(--state-hover))] {activeFilters.branch ===
										tag.name
											? 'bg-[hsl(var(--state-selected))] font-medium'
											: ''}"
										onclick={() => toggleBranchFilter(tag.name)}
									>
										<Icon name="hash" size="xs" class="shrink-0 text-muted-foreground" />
										<span class="min-w-0 flex-1 truncate">{tag.name}</span>
									</button>
								{/each}
							{/if}
						</div>
					{/if}
				{/if}
			</aside>
		{/if}

		<section class="flex min-w-0 flex-1 flex-col border-r border-border">
			{#if activeKind === 'main'}
				<div class="grid grid-cols-2 gap-1 border-b border-border p-1 xl:grid-cols-4">
					<Input
						size="sm"
						value={activeFilters.search}
						placeholder={t('domain.git.log.filterSearch')}
						oninput={(event) => {
							if (!activeDoc) return;
							patchFilters(activeDoc.id, {
								search: (event.currentTarget as HTMLInputElement).value,
							});
							scheduleReload();
						}}
					/>
					<Input
						size="sm"
						value={activeFilters.author}
						placeholder={t('domain.git.log.filterAuthor')}
						oninput={(event) => {
							if (!activeDoc) return;
							patchFilters(activeDoc.id, {
								author: (event.currentTarget as HTMLInputElement).value,
							});
							scheduleReload();
						}}
					/>
					<Input
						size="sm"
						value={activeFilters.path}
						placeholder={t('domain.git.log.filterPath')}
						oninput={(event) => {
							if (!activeDoc) return;
							patchFilters(activeDoc.id, {
								path: (event.currentTarget as HTMLInputElement).value,
							});
							scheduleReload();
						}}
					/>
					<div class="flex items-center gap-2">
						<Input
							size="sm"
							type="number"
							min="1"
							value={activeFilters.sinceDays ? String(activeFilters.sinceDays) : ''}
							placeholder={t('domain.git.log.filterDays')}
							class="min-w-0 flex-1"
							oninput={(event) => {
								if (!activeDoc) return;
								const value = Number((event.currentTarget as HTMLInputElement).value);
								patchFilters(activeDoc.id, {
									sinceDays: Number.isFinite(value) && value > 0 ? value : null,
								});
								scheduleReload();
							}}
						/>
						<Checkbox
							checked={activeFilters.firstParent}
							label={t('domain.git.log.filterFirstParent')}
							onchange={(checked) => {
								if (!activeDoc) return;
								patchFilters(activeDoc.id, { firstParent: checked });
								scheduleReload();
							}}
						/>
					</div>
				</div>
				<div class="flex items-center gap-1 border-b border-border px-2 py-1">
					<Input
						size="sm"
						value={activeData.pin}
						placeholder={t('domain.git.log.pinPlaceholder')}
						aria-label={t('domain.git.log.pinPlaceholder')}
						class="min-w-0 flex-1"
						oninput={(event) => {
							if (!activeDoc) return;
							patchDoc(activeDoc.id, {
								pin: (event.currentTarget as HTMLInputElement).value,
							});
						}}
						onkeydown={(event) => {
							if (event.key === 'Enter' && activeDoc) void loadDoc(activeDoc);
						}}
					/>
					<Button size="sm" variant="outline" onclick={() => activeDoc && void loadDoc(activeDoc)}>
						{t('domain.git.log.go')}
					</Button>
					{#if activeFilters.branch}
						<Button
							size="sm"
							variant="ghost"
							onclick={() => {
								if (!activeDoc) return;
								patchFilters(activeDoc.id, { branch: '' });
								scheduleReload(true);
							}}
						>
							{t('domain.git.log.clearBranch')}
						</Button>
					{/if}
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
						class="w-28"
						oninput={(event) => {
							if (!activeDoc) return;
							patchDoc(activeDoc.id, {
								lineRange: (event.currentTarget as HTMLInputElement).value,
							});
						}}
						onkeydown={(event) => {
							if (event.key === 'Enter' && activeDoc) void loadDoc(activeDoc);
						}}
					/>
				</div>
			{/if}

			{#if activeData.loading}
				<p class="p-3 text-caption text-muted-foreground">{t('common.loading')}</p>
			{:else if activeData.error}
				<div class="space-y-1 p-3">
					<p class="text-caption text-destructive">{activeData.error}</p>
					<Button size="sm" variant="outline" onclick={() => activeDoc && void loadDoc(activeDoc)}>
						{t('common.retry')}
					</Button>
				</div>
			{:else if activeData.commits.length === 0}
				<p class="p-3 text-caption text-muted-foreground">{t('domain.git.log.empty')}</p>
			{:else}
				<div
					bind:this={listEl}
					class="min-h-0 flex-1 overflow-y-auto"
					role="listbox"
					aria-label={t('domain.git.log.listLabel')}
					tabindex="0"
					onkeydown={onListKeydown}
				>
					{#each activeData.commits as commit, index (commit.id)}
						{@const lane = graph[index]}
						{@const badges = refBadges(commit.refs)}
						{@const active = activeData.selected.includes(commit.id)}
						<div
							role="option"
							aria-selected={active}
							class="flex w-full items-center gap-2 border-b border-border/50 px-2 py-1 text-left hover:bg-[hsl(var(--state-hover))] {active
								? 'bg-[hsl(var(--state-selected))]'
								: ''}"
						>
							<button
								type="button"
								class="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
								onclick={(event) => activeDoc && selectRow(activeDoc, commit, event)}
							>
								<span class="flex h-4 shrink-0 items-center gap-0.5" aria-hidden="true">
									{#if lane}
										{#each lane.active as activeLane, laneIndex (laneIndex)}
											<span
												class="inline-block h-4 w-1 rounded-full {laneIndex === lane.lane
													? 'bg-info'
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
													<Chip
														tone={badgeTone(badge.kind)}
														class="max-w-28 truncate"
														title={badge.label}>{badge.label}</Chip
													>
												{/each}
												{#if badges.length > 3}
													<span class="text-micro text-muted-foreground">+{badges.length - 3}</span>
												{/if}
											</span>
										{/if}
										<span class="min-w-0 flex-1 truncate text-caption">{commit.subject}</span>
									</span>
								</span>
								<span
									class="hidden w-28 shrink-0 truncate text-micro text-muted-foreground sm:block"
									title={commit.email}>{commit.author}</span
								>
								<span
									class="w-20 shrink-0 truncate text-right text-micro tabular-nums text-muted-foreground"
									title={absoluteLabel(commit.authorTimestamp)}
									>{relativeLabel(commit.authorTimestamp)}</span
								>
							</button>
							<DropdownMenu
								items={commitMenuItems(commit)}
								label={t('domain.git.log.commitActions')}
								width="14rem"
							/>
						</div>
					{/each}
				</div>
			{/if}

			<div class="flex items-center gap-1 border-t border-border px-2 py-1">
				{#if activeData.selected.length > 1}
					<span class="text-micro text-muted-foreground"
						>{t('domain.git.log.selectedCount', { count: activeData.selected.length })}</span
					>
					<Button size="sm" variant="outline" onclick={() => batchAction('cherry-pick')}>
						{t('domain.git.log.cherryPickSelected')}
					</Button>
					<Button size="sm" variant="outline" onclick={() => batchAction('revert')}>
						{t('domain.git.log.revertSelected')}
					</Button>
				{/if}
				<span class="flex-1"></span>
				{#if activeData.loadingMore}
					<span class="text-micro text-muted-foreground">{t('common.loading')}</span>
				{:else if activeData.hasMore}
					<Button
						size="sm"
						variant="ghost"
						onclick={() => activeDoc && void loadDoc(activeDoc, true)}
					>
						{t('domain.git.log.loadMore')}
					</Button>
				{:else if activeData.commits.length > 0}
					<span class="text-micro text-muted-foreground">{t('domain.git.log.endOfList')}</span>
				{/if}
			</div>
		</section>

		<aside class="flex w-80 shrink-0 flex-col overflow-y-auto p-2">
			{#if selectedCommit}
				<div class="flex items-start gap-1">
					<div class="min-w-0 flex-1">
						<p class="break-words text-caption font-medium">{selectedCommit.subject}</p>
						<p class="mt-0.5 font-mono text-micro text-muted-foreground">
							{selectedCommit.shortId}
						</p>
					</div>
					<DropdownMenu
						items={commitMenuItems(selectedCommit)}
						label={t('domain.git.log.commitActions')}
						width="14rem"
					/>
				</div>
				{#if selectedCommit.body.trim()}
					<pre
						class="mt-2 whitespace-pre-wrap break-words font-sans text-caption text-muted-foreground">{selectedCommit.body}</pre>
				{/if}
				<div class="mt-2 flex flex-wrap gap-1">
					{#each refBadges(selectedCommit.refs) as badge, index (index)}
						<Chip tone={badgeTone(badge.kind)} title={badge.label}>{badge.label}</Chip>
					{/each}
				</div>
				<p class="mt-2 text-micro text-muted-foreground">
					{selectedCommit.author} · {absoluteLabel(selectedCommit.authorTimestamp)}
				</p>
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
								onclick={() => pinTo(parent)}
							>
								{parent.slice(0, 7)}
							</button>
						{/each}
					</div>
				{/if}

				<div class="mt-3 flex items-center justify-between">
					<span class="text-micro uppercase tracking-wide text-muted-foreground"
						>{t('domain.git.log.files')}</span
					>
					<span class="text-micro text-muted-foreground">{activeData.detailFiles.length}</span>
				</div>
				{#if activeData.detailLoading}
					<p class="mt-1 text-caption text-muted-foreground">{t('common.loading')}</p>
				{:else if activeData.detailFiles.length === 0}
					<p class="mt-1 text-caption text-muted-foreground">{t('domain.git.log.noFiles')}</p>
				{:else}
					<div class="mt-1 space-y-0.5">
						{#each activeData.detailFiles as file (file.path)}
							<button
								type="button"
								class="flex w-full cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left hover:bg-[hsl(var(--state-hover))]"
								title={file.path}
								onclick={() =>
									activeKind === 'main'
										? openFileDiff(selectedCommit, file.path)
										: openFileDiff(selectedCommit, file.path)}
							>
								<span class="w-4 shrink-0 text-center font-mono text-micro text-muted-foreground"
									>{formatStatus(file.status)}</span
								>
								<span class="min-w-0 flex-1 truncate text-caption">{file.path}</span>
								{#if file.binary}
									<span class="shrink-0 text-micro text-muted-foreground"
										>{t('domain.git.binary')}</span
									>
								{:else if file.additions !== null || file.deletions !== null}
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
			{:else}
				<p class="p-2 text-caption text-muted-foreground">{t('domain.git.log.selectCommit')}</p>
			{/if}
		</aside>
	</div>
</div>

<Dialog
	open={commitDialog !== null}
	title={commitDialog?.kind === 'tag'
		? t('domain.git.log.tagCommitTitle')
		: t('domain.git.log.branchFromCommitTitle')}
	description={t('domain.git.log.nameDialogDesc', { commit: commitDialog?.commit.shortId ?? '' })}
	onclose={() => (commitDialog = null)}
>
	<div class="space-y-2">
		<Input
			value={commitDialog?.name ?? ''}
			aria-label={t('domain.git.log.nameLabel')}
			placeholder={t('domain.git.log.namePlaceholder')}
			size="sm"
			oninput={(event) => {
				if (commitDialog) {
					commitDialog = {
						...commitDialog,
						name: (event.currentTarget as HTMLInputElement).value,
					};
				}
			}}
			onkeydown={(event) => {
				if (event.key === 'Enter') void confirmCommitDialog();
			}}
		/>
		<div class="flex items-center justify-end gap-2">
			<Button size="sm" variant="ghost" onclick={() => (commitDialog = null)}>
				{t('common.cancel')}
			</Button>
			<Button
				size="sm"
				variant="default"
				disabled={!commitDialog?.name.trim()}
				onclick={() => void confirmCommitDialog()}
			>
				{t('common.confirm')}
			</Button>
		</div>
	</div>
</Dialog>
