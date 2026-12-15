<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import SplitView from '#lib/components/layout/SplitView.svelte';
	import ExecutionCard from '#lib/components/domain/ExecutionCard.svelte';
	import ExecutionInspector from '#lib/components/domain/ExecutionInspector.svelte';
	import FilterBar from '#lib/ui/components/FilterBar.svelte';
	import MetricGrid from '#lib/components/domain/MetricGrid.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import DataTable from '#lib/ui/components/DataTable.svelte';
	import type { Column } from '#lib/ui/components/table';
	import CursorPager from '#lib/ui/components/CursorPager.svelte';
	import { LIST_GRID_DENSE } from '#lib/ui/components/variants';
	import CreateTaskPanel from '#lib/components/domain/CreateTaskPanel.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { getUnifiedExecutionStats, listUnifiedExecutions } from '#lib/services/executions';
	import { rerunWorkflowRun } from '#lib/services/run';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import SessionInspector from '#lib/components/domain/SessionInspector.svelte';
	import type { Execution, Metric } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { formatDateTime } from '#lib/utils/format';
	import { t } from '#lib/i18n';
	import { watchListInvalidation } from '#lib/services/list-invalidation';
	import type { StreamState } from '#lib/api/sse';

	/** Wire values of the backend execution status enum; the list endpoint
	 * matches them with exact equality, so aliasing them would filter to
	 * nothing. */
	const STATUS_OPTIONS = [
		{ value: 'created', label: t('domain.runs.statusCreated') },
		{ value: 'running', label: t('domain.runs.statusRunning') },
		{ value: 'paused', label: t('domain.runs.statusPaused') },
		{ value: 'completed', label: t('domain.runs.statusCompleted') },
		{ value: 'failed', label: t('domain.runs.statusFailed') },
		{ value: 'stopped', label: t('domain.runs.statusStopped') },
		{ value: 'cancelled', label: t('domain.runs.statusCancelled') },
		{ value: 'timeout', label: t('domain.runs.statusTimeout') },
	];

	const initial = parseListParams(page.url as unknown as URL);

	function engineFrom(value: string | undefined): 'all' | 'workflow' | 'agent' | 'chat' {
		return value === 'workflow' || value === 'agent' || value === 'chat' ? value : 'all';
	}

	function shapeFrom(value: string | undefined): 'all' | 'linear' | 'tree' {
		return value === 'linear' || value === 'tree' ? value : 'all';
	}

	function rangeFrom(value: string | undefined): 'all' | 'today' | 'last7' | 'last30' {
		return value === 'today' || value === 'last7' || value === 'last30' ? value : 'all';
	}

	let query = $state(initial.q ?? '');
	let status = $state(
		STATUS_OPTIONS.some((option) => option.value === initial.status) ? (initial.status ?? '') : '',
	);
	let engine = $state<'all' | 'workflow' | 'agent' | 'chat'>(engineFrom(initial.engine));
	/** Chat-only narrowing; tree sessions are chat executions with a shape. */
	let shape = $state<'all' | 'linear' | 'tree'>(shapeFrom(initial.shape));
	let versionFilter = $state(initial.version ?? '');
	let timeRange = $state<'all' | 'today' | 'last7' | 'last30'>(rangeFrom(initial.range));
	let lineage = $state<'all' | 'root' | 'child'>('all');
	let autoInsert = $state(false);
	let insertedIds = $state<Set<string>>(new Set());
	let view = $state<'list' | 'table'>('list');
	// Deep links restore the selection; otherwise nothing is selected
	// until the user picks a row. The effect below writes the selection
	// back to `?id=`.
	let selectedId = $state<string | null>(initial.id ?? null);
	let compareMode = $state(false);
	let requestedDefinition = $state(initial.definition ?? null);
	let requestedVersion = $state(initial.version ?? null);
	let showTaskPanel = $state(requestedDefinition !== null);
	let compareId = $state<string | null>(null);
	let compareDetail = $state<Execution | null>(null);
	let rerunningId = $state<string | null>(null);
	let allExecutions = $state<{ items: Execution[]; hasMore: boolean }>({
		items: [],
		hasMore: false,
	});
	let nextCursor = $state<string | null>(null);
	let detail = $state<Execution | null>(null);
	let overviewMetrics = $state<Metric[]>([]);
	let loading = $state(true);
	/** Background refetch keeps the list mounted; only the first load shows skeletons. */
	let refreshing = $state(false);
	let loadingMore = $state(false);
	let error = $state<string | null>(null);
	let hasUpdates = $state(false);
	let listLiveState = $state<StreamState>('closed');
	let stopListLive: (() => void) | null = null;

	const EXECUTIONS_PAGE = 200;

	/** Server-side filters shared by the first page, load-more and inserts. */
	function listFilters(): {
		status?: string;
		executionType?: string;
		sessionShape?: string;
		startedFrom?: number;
	} {
		return {
			status: status || undefined,
			executionType: shape !== 'all' ? 'chat' : engine === 'all' ? undefined : engine,
			sessionShape: shape === 'all' ? undefined : shape,
			startedFrom: rangeStart(timeRange),
		};
	}

	function rangeStart(range: 'all' | 'today' | 'last7' | 'last30'): number | undefined {
		if (range === 'all') return undefined;
		const dayMs = 24 * 60 * 60 * 1000;
		const days = range === 'today' ? 1 : range === 'last7' ? 7 : 30;
		return Date.now() - days * dayMs;
	}

	onMount(() => {
		void reload();
		stopListLive = watchListInvalidation({
			onDirty: () => {
				if (loading || refreshing || loadingMore) {
					hasUpdates = true;
					return;
				}
				if (typeof document !== 'undefined' && document.hidden) {
					hasUpdates = true;
					return;
				}
				if (autoInsert) {
					void insertLatest();
					return;
				}
				// Background activity waits for user confirmation so the
				// list, selection and focus stay put until Refresh.
				hasUpdates = true;
			},
			onState: (state) => {
				listLiveState = state;
			},
		});
	});

	onDestroy(() => {
		stopListLive?.();
		stopListLive = null;
	});

	async function reload(): Promise<void> {
		// Background refreshes keep the rendered list and focus in place;
		// only the very first load swaps in skeletons.
		const background = allExecutions.items.length > 0;
		const active =
			typeof document === 'undefined' ? null : (document.activeElement as HTMLElement | null);
		const takeFocusBack =
			background &&
			(active == null ||
				active === document.body ||
				active.closest?.('[data-execution-id]') != null);
		if (background) {
			refreshing = true;
		} else {
			loading = true;
			error = null;
		}
		hasUpdates = false;
		try {
			// Unified execution view only: the old workflow-view list is frozen
			// and draining, so every engine filter goes through one endpoint.
			const [page, metrics] = await Promise.all([
				listUnifiedExecutions({ limit: EXECUTIONS_PAGE, ...listFilters() }),
				getUnifiedExecutionStats(),
			]);
			allExecutions = { items: page.items, hasMore: page.hasMore };
			nextCursor = 'nextCursor' in page ? page.nextCursor : null;
			overviewMetrics = metrics;
			// No auto-select: the inspector only opens for an explicit
			// pick or a deep link. Drop a stale selection instead of
			// inventing a new one so filtering never jumps the detail.
			if (selectedId !== null) {
				const ids = new Set(page.items.map((item) => item.id));
				if (!ids.has(selectedId)) {
					selectedId = null;
				}
			}
		} catch (e) {
			const message = e instanceof Error ? e.message : String(e);
			if (background) {
				toasts.error(t('page.executions.loadFailed'), message);
			} else {
				error = message;
			}
		} finally {
			loading = false;
			refreshing = false;
			if (takeFocusBack) queueMicrotask(() => focusSelectedCard(selectedId));
		}
	}

	async function loadMore(): Promise<void> {
		if (loadingMore || !allExecutions.hasMore) return;
		loadingMore = true;
		try {
			const page = await listUnifiedExecutions({
				limit: EXECUTIONS_PAGE,
				cursor: nextCursor ?? undefined,
				...listFilters(),
			});
			nextCursor = 'nextCursor' in page ? page.nextCursor : null;
			allExecutions = {
				items: [...allExecutions.items, ...page.items],
				hasMore: page.hasMore,
			};
		} catch (e) {
			console.error('Failed to load more executions:', e);
			toasts.error(t('page.executions.moreUnavailable'));
		} finally {
			loadingMore = false;
		}
	}

	/** Optional incremental insert: prepend only unseen rows with a flash. */
	async function insertLatest(): Promise<void> {
		try {
			const page = await listUnifiedExecutions({ limit: 50, ...listFilters() });
			const known = new Set(allExecutions.items.map((item) => item.id));
			const fresh = page.items.filter((item) => !known.has(item.id));
			if (fresh.length === 0) return;
			allExecutions = {
				items: [...fresh, ...allExecutions.items],
				hasMore: allExecutions.hasMore,
			};
			insertedIds = new Set(fresh.map((item) => item.id));
			setTimeout(() => {
				insertedIds = new Set();
			}, 3000);
		} catch {
			hasUpdates = true;
		}
	}

	$effect(() => {
		const id = selectedId;
		if (!id) {
			detail = null;
			return;
		}
		// Agent and chat runs render through the session inspector, which
		// loads its own data; only workflow runs use the unified inspector.
		const row = allExecutions.items.find((item) => item.id === id) ?? null;
		if (!row || row.kind === 'agent' || row.kind === 'chat') {
			detail = null;
			return;
		}
		detail = row;
	});

	$effect(() => {
		const id = compareId;
		if (!compareMode || !id) {
			compareDetail = null;
			return;
		}
		if (id === selectedId) {
			compareDetail = null;
			return;
		}
		// The compare view is the workflow run inspector; non-workflow
		// candidates never enter it.
		const row = allExecutions.items.find((item) => item.id === id) ?? null;
		if (!row || row.kind === 'agent' || row.kind === 'chat') {
			compareDetail = null;
			return;
		}
		compareDetail = row;
	});
	// The status travels to the server; the free-text query only narrows the
	// page already fetched, which is why it filters names/ids instead of payloads.
	// Version, lineage and free text narrow the loaded page: the list endpoint
	// has no dedicated fields for them yet. Status, engine, chat shape and the
	// time range are pushed to the server by `listFilters`.
	const filtered = $derived(
		allExecutions.items.filter((execution) => {
			const needle = query.trim().toLowerCase();
			const matchesQuery =
				!needle ||
				execution.workflowName.toLowerCase().includes(needle) ||
				execution.id.toLowerCase().includes(needle);
			const versionNeedle = versionFilter.trim().toLowerCase();
			const matchesVersion =
				!versionNeedle || (execution.version ?? '').toLowerCase().includes(versionNeedle);
			const matchesLineage =
				lineage === 'all' ||
				(lineage === 'root' && !execution.parentExecutionId) ||
				(lineage === 'child' && !!execution.parentExecutionId);
			const matchesShape =
				shape === 'all' || (execution.kind === 'chat' && execution.shape === shape);
			return matchesQuery && matchesVersion && matchesLineage && matchesShape;
		}),
	);

	const activeFilterCount = $derived(
		(status ? 1 : 0) +
			(versionFilter.trim() ? 1 : 0) +
			(timeRange !== 'all' ? 1 : 0) +
			(engine !== 'all' ? 1 : 0) +
			(shape !== 'all' ? 1 : 0) +
			(lineage !== 'all' ? 1 : 0) +
			(query.trim() ? 1 : 0),
	);

	// Keep list state linkable: selection and the server-side filters survive
	// reloads and shares. Client-only filters are carried too so a refresh
	// never changes what the user sees.
	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			id: selectedId ?? '',
			q: query.trim(),
			status,
			engine: engine === 'all' ? '' : engine,
			shape: shape === 'all' ? '' : shape,
			range: timeRange === 'all' ? '' : timeRange,
			version: versionFilter.trim(),
		});
	});

	function focusCard(id: string): void {
		document.querySelector(`[data-execution-id="${id}"]`)?.scrollIntoView({ block: 'nearest' });
	}

	/** Return keyboard focus to the selected card after a background reload:
	 * the selected row when it still exists, otherwise the first card.
	 * Only takes focus back when it was inside the list or already lost. */
	function focusSelectedCard(id: string | null): void {
		if (!id) return;
		const scoped = document.querySelector<HTMLButtonElement>(
			`[data-execution-id="${CSS.escape(id)}"] button`,
		);
		(scoped ?? document.querySelector<HTMLButtonElement>('[data-execution-id] button'))?.focus();
	}

	function moveSelection(delta: number): void {
		if (filtered.length === 0) return;
		const ids = filtered.map((execution) => execution.id);
		const index = selectedId ? ids.indexOf(selectedId) : -1;
		const next = ids[(index + delta + ids.length) % ids.length] ?? null;
		if (next) {
			selectedId = next;
			focusCard(next);
		}
	}

	function handleListKeys(event: KeyboardEvent): void {
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			moveSelection(1);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			moveSelection(-1);
		} else if (event.key === 'Enter' && selectedId) {
			event.preventDefault();
			void goto(resolve('/executions/[id]', { id: selectedId }));
		}
	}

	function openExecution(execution: Execution): void {
		void goto(resolve('/executions/[id]', { id: execution.id }));
	}

	async function rerunExecution(execution: Execution): Promise<void> {
		if (rerunningId) return;
		rerunningId = execution.id;
		try {
			const id = await rerunWorkflowRun(execution.id);
			toasts.success(t('domain.runs.rerunStarted'), id);
			await reload();
		} catch (e) {
			toasts.error(t('domain.runs.rerunFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			rerunningId = null;
		}
	}

	const selected = $derived(detail);
	const compared = $derived(compareDetail);

	// The inspector switches by executor kind: agent and chat runs render
	// the session transcript, workflow runs render the run inspector.
	const selectedKind = $derived(
		filtered.find((execution) => execution.id === selectedId)?.kind ?? 'workflow',
	);

	/** Full-page detail routes: the split pane only previews the overview, so
	 * the header link is how a user reaches the tab strip and wide canvas. */
	const inspectorHref = $derived(
		selectedId ? resolve('/executions/[id]', { id: selectedId }) : undefined,
	);
	const secondaryHref = $derived(
		compareMode && compareId ? resolve('/executions/[id]', { id: compareId }) : undefined,
	);

	// Compare candidates exclude the primary selection so A/B never render
	// the same run twice. Labels stay short: the full id remains in detail.
	// Only workflow runs are comparable: the compare view is the run
	// inspector, while agent and chat runs render the session transcript.
	const compareOptions = $derived(
		filtered
			.filter((execution) => execution.id !== selectedId && execution.kind === 'workflow')
			.map((execution) => ({
				value: execution.id,
				label: `${execution.workflowName} · ${execution.id.slice(0, 8)}`,
			})),
	);

	function toggleCompare(): void {
		compareMode = !compareMode;
		if (compareMode && !compareId) {
			compareId = compareOptions[0]?.value ?? null;
		}
		if (!compareMode) {
			compareId = null;
			compareDetail = null;
		}
	}

	function swapCompare(): void {
		const primary = selectedId;
		selectedId = compareId;
		compareId = primary;
		const primaryDetail = detail;
		detail = compareDetail;
		compareDetail = primaryDetail;
	}

	const executionColumns: Column<Execution>[] = [
		{
			key: 'id',
			header: t('page.executions.columnExecution'),
			text: (execution) => execution.id,
			cellClass: 'font-mono text-caption',
		},
		{
			key: 'workflow',
			header: t('page.executions.columnWorkflow'),
			text: (execution) => execution.workflowName,
		},
		{
			key: 'status',
			header: t('page.executions.columnStatus'),
			cell: executionStatusCell,
		},
		{
			key: 'started',
			header: t('page.executions.columnStarted'),
			text: (execution) => formatDateTime(execution.startedAt),
			cellClass: 'tabular-nums text-caption text-muted-foreground',
		},
		{
			key: 'tasks',
			header: t('page.executions.columnTasks'),
			align: 'right',
			text: (execution) => `${execution.tasksDone}/${execution.tasksTotal}`,
			cellClass: 'tabular-nums text-caption text-muted-foreground',
		},
		{
			key: 'failed',
			header: t('page.executions.columnFailed'),
			align: 'right',
			text: (execution) => (execution.failedNodes > 0 ? `${execution.failedNodes}` : '—'),
			cellClass: 'tabular-nums text-caption text-muted-foreground',
		},
		{
			key: 'version',
			header: t('common.version'),
			text: (execution) => (execution.version ? `v${execution.version}` : '—'),
			cellClass: 'font-mono text-caption text-muted-foreground',
		},
		{
			key: 'lineage',
			header: t('page.executions.columnLineage'),
			text: (execution) =>
				execution.parentExecutionId
					? t('page.executions.lineageChild')
					: execution.rerunOf
						? t('page.executions.lineageRerun')
						: t('page.executions.lineageRoot'),
			cellClass: 'text-caption text-muted-foreground',
		},
	];
</script>

<SplitView
	inspectorTitle={t('page.executionDetail.titleFallback')}
	inspectorOpen={selectedId !== null}
	oninspectorclose={() => (selectedId = null)}
	{inspectorHref}
	{secondaryHref}
	dual={compareMode}
	secondaryTitle={t('page.executions.compare')}
	secondaryOpen={compareMode && compareId !== null}
	class="h-full"
>
	<PageShell title={t('page.executions.title')} {refreshing} onrefresh={() => void reload()}>
		{#snippet actions()}
			<Button
				variant="outline"
				size="sm"
				onclick={() => (view = view === 'list' ? 'table' : 'list')}
			>
				<Icon name={view === 'list' ? 'blocks' : 'menu'} size={13} />
				{view === 'list' ? t('page.executions.table') : t('page.executions.cards')}
			</Button>
			<Button variant="outline" size="sm" active={compareMode} onclick={toggleCompare}>
				<Icon name="copy" size={13} />
				{t('page.executions.compare')}
			</Button>
			<Button size="sm" active={showTaskPanel} onclick={() => (showTaskPanel = !showTaskPanel)}>
				<Icon name="play" size={13} />
				{t('page.executions.newTask')}
			</Button>
			<Button size="sm" href="/templates?tab=workflow">
				<Icon name="blocks" size={13} />
				{t('page.executions.startFromWorkflow')}
			</Button>
		{/snippet}

		{#if hasUpdates}
			<div class="mb-3 flex items-center justify-between gap-2 surface px-3 py-2">
				<span class="text-caption text-muted-foreground">
					{t('page.executions.newActivity')}
					{listLiveState === 'reconnecting' ? ` (${t('page.executions.reconnecting')})` : ''}
				</span>
				<span class="flex items-center gap-2">
					<Checkbox bind:checked={autoInsert} label={t('page.executions.autoInsert')} />
					<Button size="sm" variant="outline" onclick={() => void reload()}
						>{t('common.refresh')}</Button
					>
				</span>
			</div>
		{/if}
		{#if showTaskPanel}
			<div class="mb-3">
				<CreateTaskPanel
					initialDefinition={requestedDefinition}
					initialVersion={requestedVersion}
					onstarted={(executionId) => {
						showTaskPanel = false;
						void goto(resolve('/executions/[id]', { id: executionId }));
					}}
				/>
			</div>
		{/if}
		<MetricGrid metrics={overviewMetrics} class="mb-3" />

		<FilterBar
			bind:query
			bind:status
			statusOptions={STATUS_OPTIONS}
			placeholder={t('page.executions.filterPlaceholder')}
			class="mb-3"
			onstatuschange={() => void reload()}
		>
			{#snippet trailing()}
				<Input bind:value={versionFilter} placeholder={t('common.version')} class="w-28" />
				<Select
					value={timeRange}
					options={[
						{ value: 'all', label: t('page.executions.timeAll') },
						{ value: 'today', label: t('page.executions.timeToday') },
						{ value: 'last7', label: t('page.executions.timeLast7') },
						{ value: 'last30', label: t('page.executions.timeLast30') },
					]}
					size="sm"
					class="w-36"
					onchange={(value) => {
						timeRange =
							value === 'today' || value === 'last7' || value === 'last30' ? value : 'all';
						selectedId = null;
						void reload();
					}}
				/>
				<Select
					value={engine}
					options={[
						{ value: 'all', label: t('page.executions.engineAll') },
						{ value: 'workflow', label: t('page.executions.engineWorkflow') },
						{ value: 'agent', label: t('page.executions.engineAgent') },
						{ value: 'chat', label: t('page.executions.engineChat') },
					]}
					size="sm"
					class="w-36"
					onchange={(value) => {
						engine = value === 'agent' || value === 'workflow' || value === 'chat' ? value : 'all';
						if (engine !== 'chat') shape = 'all';
						selectedId = null;
						void reload();
					}}
				/>
				<Select
					value={shape}
					options={[
						{ value: 'all', label: t('page.executions.shapeAll') },
						{ value: 'linear', label: t('page.executions.shapeLinear') },
						{ value: 'tree', label: t('page.executions.shapeTree') },
					]}
					size="sm"
					class="w-32"
					onchange={(value) => {
						shape = value === 'linear' || value === 'tree' ? value : 'all';
						selectedId = null;
						void reload();
					}}
				/>
				<Select
					value={lineage}
					options={[
						{ value: 'all', label: t('page.executions.scopeAll') },
						{ value: 'root', label: t('page.executions.scopeRoot') },
						{ value: 'child', label: t('page.executions.scopeChild') },
					]}
					size="sm"
					class="w-32"
					onchange={(value) => {
						lineage = value === 'root' || value === 'child' ? value : 'all';
					}}
				/>
				<span class="text-caption tabular-nums text-muted-foreground">
					{activeFilterCount > 0
						? t('page.executions.filterSummary', {
								count: activeFilterCount,
								shown: filtered.length,
							})
						: t('page.executions.shownSummary', { count: filtered.length })}
				</span>
				<Checkbox
					bind:checked={autoInsert}
					label={t('page.executions.autoInsert')}
					title={t('page.executions.autoInsertTitle')}
				/>
			{/snippet}
		</FilterBar>

		{#if compareMode}
			<div class="mb-3 flex flex-wrap items-center gap-2 surface px-3 py-2">
				<span class="text-caption text-muted-foreground">
					{t('page.executions.compareA')}
					<span class="font-mono">{selectedId?.slice(0, 8) ?? '—'}</span>
					{t('page.executions.compareWithB')}
				</span>
				<Select
					value={compareId ?? ''}
					options={compareOptions}
					size="sm"
					placeholder={t('page.executions.selectBPlaceholder')}
					class="w-64"
					onchange={(value) => (compareId = value || null)}
				/>
				<IconButton
					icon="arrow-right"
					label={t('page.executions.swap')}
					disabled={!selectedId || !compareId}
					onclick={swapCompare}
				/>
				<span class="text-micro text-muted-foreground">
					{t('page.executions.compareHint')}
				</span>
			</div>
		{/if}

		<PageState
			{loading}
			{error}
			errorTitle={t('page.executions.loadFailed')}
			empty={filtered.length === 0}
			emptyIcon="activity"
			emptyTone="brand"
			emptyTitle={t('page.executions.noMatch')}
			emptyDescription={t('page.executions.noMatchDesc')}
			skeleton="cards"
			onretry={() => void reload()}
		>
			{#if view === 'list'}
				<div
					class={LIST_GRID_DENSE}
					onkeydown={handleListKeys}
					role="presentation"
				>
					{#each filtered as execution (execution.id)}
						<ExecutionCard
							{execution}
							selected={selectedId === execution.id}
							class={insertedIds.has(execution.id) ? 'animate-row-in border-success/50' : ''}
							onselect={(item) => (selectedId = item.id)}
							onopen={openExecution}
							onrerun={(item) => void rerunExecution(item)}
							rerunning={rerunningId === execution.id}
						/>
					{/each}
					{#if loadingMore}
						<Skeleton shape="block" height="72px" class="rounded-lg" />
						<Skeleton shape="block" height="72px" class="rounded-lg" />
					{/if}
				</div>
			{:else}
				<Card bodyClass="p-0">
					<DataTable
						columns={executionColumns}
						rows={filtered}
						rowKey={(execution) => execution.id}
						selectedKey={selectedId}
						onrowclick={(execution) => (selectedId = execution.id)}
						virtualize={false}
					/>
				</Card>
			{/if}
		</PageState>

		<CursorPager
			shown={filtered.length}
			hasMore={allExecutions.hasMore}
			loading={loadingMore}
			pageSize={EXECUTIONS_PAGE}
			onloadmore={() => void loadMore()}
			class="mt-3 surface"
		/>
	</PageShell>

	{#snippet inspector()}
		{#if selectedKind === 'agent' || selectedKind === 'chat'}
			{#if selectedId}
				<SessionInspector sessionId={selectedId} graphView="overview" />
			{/if}
		{:else if selected}
			<ExecutionInspector
				execution={selected}
				graphView="overview"
				onrefresh={() => void reload()}
			/>
		{/if}
	{/snippet}

	{#snippet secondary()}
		{#if compared}
			<ExecutionInspector
				execution={compared}
				graphView="overview"
				onrefresh={() => void reload()}
			/>
		{:else}
			<EmptyState
				icon="copy"
				title={t('page.executions.selectB')}
				description={t('page.executions.selectBDesc')}
				class="m-3 surface"
			/>
		{/if}
	{/snippet}
</SplitView>

{#snippet executionStatusCell(execution: Execution)}
	<StatusBadge status={execution.status} size="sm" />
{/snippet}
