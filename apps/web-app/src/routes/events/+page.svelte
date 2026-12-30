<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import FilterBar from '#lib/ui/components/FilterBar.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import CursorPager from '#lib/ui/components/CursorPager.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import { LIST_GRID, ROW_ITEM_BUTTON, ROW_LIST } from '#lib/ui/components/variants';
	import PageState from '#lib/components/layout/PageState.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import {
		listEvents,
		listDependencies,
		getDiagnostics,
		deleteAllEvents,
	} from '#lib/services/events';
	import type { Dependency, Diagnostic, EventRecord } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { CursorPagedList } from '#lib/stores/paged-list.svelte';
	import { SectionLoader } from '#lib/stores/section-loader.svelte';
	import {
		formatDateTime,
		formatDuration,
		formatNumber,
		formatRelativeTime,
	} from '#lib/utils/format';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { message, t } from '#lib/i18n';

	const TABS = [
		{ id: 'stream', label: message('page.events.stream') },
		{ id: 'dependencies', label: message('page.events.dependencies') },
		{ id: 'operations', label: message('page.events.operations') },
	];

	const initial = parseListParams(page.url as unknown as URL);

	const requestedTab = initial.tab;
	let tab = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'stream',
	);

	let query = $state('');
	let expandedId = $state<string | null>(null);
	let executionFilter = $state(initial.execution ?? '');
	let executionDraft = $state(initial.execution ?? '');
	const EVENTS_PAGE = 100;

	// Server-side type filter, so a global fire audit (HOOK_TRIGGERED,
	// triggered subgraphs) does not depend on the loaded window.
	const TYPE_NAMES = [
		'HOOK_TRIGGERED',
		'NODE_CUSTOM_EVENT',
		'WORKFLOW_EXECUTION_STARTED',
		'WORKFLOW_EXECUTION_COMPLETED',
		'WORKFLOW_EXECUTION_FAILED',
		'AGENT_STARTED',
		'AGENT_COMPLETED',
		'AGENT_FAILED',
		'TRIGGERED_SUBGRAPH_STARTED',
		'TRIGGERED_SUBGRAPH_COMPLETED',
		'TRIGGERED_SUBGRAPH_FAILED',
	];
	const TYPE_OPTIONS = [
		{ value: '', label: message('page.events.allTypes') },
		...TYPE_NAMES.map((name) => ({ value: name, label: name })),
	];
	let typeFilter = $state(TYPE_NAMES.includes(initial.type ?? '') ? (initial.type as string) : '');

	const eventList = new CursorPagedList<EventRecord>({
		pageSize: EVENTS_PAGE,
		key: (event) => event.id,
		fetch: (cursor, limit) =>
			listEvents({
				limit,
				cursor: cursor ?? undefined,
				executionId: executionFilter.trim() || undefined,
				eventTypes: typeFilter || undefined,
			}),
	});

	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'stream' ? '' : tab,
			execution: executionFilter,
			type: typeFilter,
		});
	});

	let dependencies = $state<Dependency[]>([]);
	let diagnostics = $state<Diagnostic[]>([]);
	const segments = new SectionLoader();

	const loading = $derived(tab === 'stream' ? eventList.initialLoading : segments.loading);
	const refreshing = $derived(tab === 'stream' ? eventList.refreshing : segments.refreshing);
	const loadError = $derived(
		tab === 'stream' ? (eventList.items.length === 0 ? eventList.error : null) : segments.error,
	);

	// Load the active segment once per tab switch. `untrack` keeps list state
	// writes from re-triggering this effect while the fetch is in flight.
	$effect(() => {
		const current = tab;
		untrack(() => {
			void loadTab(current);
		});
	});

	async function loadTab(current: string): Promise<void> {
		if (current === 'stream') {
			await eventList.reload();
			if (eventList.error && eventList.items.length > 0) {
				toasts.error(t('page.events.requestFailed'), eventList.error);
			}
			return;
		}
		// Manual refreshes keep old rows on screen while the refetch runs.
		const background =
			current === 'dependencies' ? dependencies.length > 0 : diagnostics.length > 0;
		const result = await segments.loadOnce(
			current,
			async () => {
				if (current === 'dependencies') {
					dependencies = await listDependencies();
				} else {
					diagnostics = await getDiagnostics();
				}
			},
			{ background },
		);
		if (!result.ok && background && result.error) {
			toasts.error(t('page.events.requestFailed'), result.error);
		}
	}

	function applyExecutionFilter(): void {
		executionFilter = executionDraft.trim();
		void eventList.reload();
	}

	function applyTypeFilter(value: string): void {
		typeFilter = value;
		void eventList.reload();
	}

	async function loadMoreEvents(): Promise<void> {
		await eventList.loadMore();
		if (eventList.error) {
			toasts.error(t('page.events.requestFailed'), eventList.error);
		}
	}

	async function reload(): Promise<void> {
		segments.invalidate();
		await loadTab(tab);
	}

	async function clearEvents(): Promise<void> {
		try {
			await deleteAllEvents();
			await reload();
			toasts.success(t('page.events.cleared'));
		} catch (error) {
			toasts.error(t('page.events.clearFailed'), error instanceof Error ? error.message : '');
		}
	}

	const filtered = $derived(
		eventList.items.filter((event) => {
			const needle = query.trim().toLowerCase();
			return (
				!needle ||
				event.type.toLowerCase().includes(needle) ||
				event.source.toLowerCase().includes(needle) ||
				event.payload.toLowerCase().includes(needle)
			);
		}),
	);

	function emptyCopyFor(current: string): {
		title: string;
		description: string;
	} {
		if (current === 'dependencies') {
			return {
				title: t('page.events.noDependencies'),
				description: t('page.events.noDependenciesDesc'),
			};
		}
		if (current === 'operations') {
			return {
				title: t('page.events.noDiagnostics'),
				description: t('page.events.noDiagnosticsDesc'),
			};
		}
		return {
			title: query.trim() ? t('page.events.noMatching') : t('page.events.noCaptured'),
			description: query.trim() ? t('page.events.noMatchingDesc') : t('page.events.noCapturedDesc'),
		};
	}

	const isEmpty = $derived(
		tab === 'stream'
			? filtered.length === 0 && !eventList.hasMore
			: tab === 'dependencies'
				? dependencies.length === 0
				: diagnostics.length === 0,
	);

	const emptyCopy = $derived(emptyCopyFor(tab));
</script>

<PageShell
	title={t('page.events.title')}
	contentId="events-panel"
	{refreshing}
	onrefresh={() => void reload()}
>
	{#snippet meta()}
		<span class="flex items-center gap-1.5 text-caption text-muted-foreground">
			<span class="h-1.5 w-1.5 rounded-full bg-muted-foreground" aria-hidden="true"></span>
			{t('page.events.manualRefresh')}
		</span>
	{/snippet}
	{#snippet actions()}
		<ConfirmButton
			label={t('page.events.clearAll')}
			confirmLabel={t('page.events.clearAllConfirm')}
			cancelLabel={t('common.cancel')}
			icon="trash"
			requireText={t('page.events.clearPhrase')}
			requireTextLabel={t('page.events.clearPrompt')}
			onconfirm={() => void clearEvents()}
		/>
	{/snippet}

	{#snippet tabs(panelId: string)}
		<Segmented items={TABS} bind:value={tab} {panelId} />
	{/snippet}

	{#if tab === 'stream'}
		<FilterBar bind:query placeholder={t('page.events.filterPlaceholder')} class="mb-3">
			{#snippet trailing()}
				<Input
					bind:value={executionDraft}
					placeholder={t('page.events.executionFilterPlaceholder')}
					class="w-56"
					onchange={applyExecutionFilter}
				/>
				<Select
					size="sm"
					title={t('page.events.typeFilter')}
					value={typeFilter}
					options={TYPE_OPTIONS}
					placeholder={t('page.events.allTypes')}
					class="w-48"
					onchange={applyTypeFilter}
				/>
				<span class="shrink-0 text-caption text-muted-foreground">
					{t('page.events.eventCount', { count: filtered.length })}
				</span>
			{/snippet}
		</FilterBar>
	{/if}

	<PageState
		{loading}
		error={loadError}
		empty={isEmpty}
		emptyTitle={emptyCopy.title}
		emptyDescription={emptyCopy.description}
		skeleton={tab === 'stream' ? 'table' : tab === 'dependencies' ? 'table' : 'cards'}
		onretry={() => void reload()}
	>
		{#if tab === 'stream'}
			<Card bodyClass="p-0">
				<ul class={ROW_LIST}>
					{#each filtered as event (event.id)}
						<li>
							<button
								type="button"
								onclick={() => (expandedId = expandedId === event.id ? null : event.id)}
								class={ROW_ITEM_BUTTON}
							>
								<span class="w-40 shrink-0 truncate font-mono text-caption">{event.type}</span>
								<span class="min-w-0 flex-1 truncate text-caption text-muted-foreground">
									{event.source}
								</span>
								{#if event.hook}
									<Badge variant="outline" class="shrink-0 font-mono">
										{event.hook.hookTypes.join(', ')}
									</Badge>
									{#if event.hook.outcome}
										<Badge
											variant={event.hook.blocked
												? 'danger'
												: event.hook.outcome === 'vetoed_observed'
													? 'warning'
													: 'success'}
											class="shrink-0 font-mono"
										>
											{event.hook.outcome}
										</Badge>
									{/if}
								{/if}
								{#if event.executionId}
									<Badge variant="outline" class="shrink-0">{event.executionId}</Badge>
								{/if}
								<span
									class="w-28 shrink-0 text-right text-micro tabular-nums text-muted-foreground"
								>
									{formatRelativeTime(event.at)}
								</span>
								<Icon
									name="chevron-down"
									size="sm"
									class="shrink-0 text-muted-foreground transition-transform {expandedId ===
									event.id
										? 'rotate-180'
										: ''}"
								/>
							</button>
							{#if expandedId === event.id}
								<div class="animate-panel-in border-t border-border bg-muted/40 px-3 py-2">
									<pre class="overflow-x-auto font-mono text-micro">{event.payload}</pre>
									{#if event.hook}
										{#each event.hook.vetoReasons as reason, reasonIndex (reasonIndex)}
											<p class="mt-1 text-micro text-destructive">{reason}</p>
										{/each}
										{#if event.hook.eventCategory || event.hook.durationMs !== null}
											<p class="mt-1 text-micro text-muted-foreground">
												{#if event.hook.eventCategory}
													<span class="font-mono">{event.hook.eventCategory}</span>
												{/if}
												{#if event.hook.eventCategory && event.hook.durationMs !== null}
													<span class="px-1">·</span>
												{/if}
												{#if event.hook.durationMs !== null}
													<span>{formatDuration(event.hook.durationMs)}</span>
												{/if}
											</p>
										{/if}
									{/if}
									<p class="mt-1 text-micro text-muted-foreground">
										{formatDateTime(event.at)}
									</p>
								</div>
							{/if}
						</li>
					{/each}
				</ul>
			</Card>
			<CursorPager
				shown={filtered.length}
				hasMore={eventList.hasMore}
				loading={eventList.loadingMore}
				pageSize={EVENTS_PAGE}
				onloadmore={() => void loadMoreEvents()}
				class="mt-3 surface"
			/>
		{:else if tab === 'dependencies'}
			<Card title={t('page.events.callersImpact')}>
				<ul class={ROW_LIST}>
					{#each dependencies as dependency (dependency.id)}
						<li class="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0">
							<div class="min-w-0">
								<p class="truncate text-caption">
									<span class="font-mono">{dependency.caller}</span>
									<Icon name="arrow-right" size="xs" class="mx-1 inline text-muted-foreground" />
									<span class="font-mono">{dependency.callee}</span>
								</p>
								<p class="mt-0.5 text-micro text-muted-foreground">
									{dependency.kind} · {formatRelativeTime(dependency.lastCalledAt)}
								</p>
							</div>
							<span class="shrink-0 text-caption tabular-nums text-muted-foreground">
								{t('page.events.callCount', { count: formatNumber(dependency.calls) })}
							</span>
						</li>
					{/each}
				</ul>
			</Card>
		{:else}
			<div class={LIST_GRID}>
				{#each diagnostics as diagnostic (diagnostic.name)}
					<Card title={diagnostic.name}>
						{#snippet actions()}
							<StatusBadge status={diagnostic.status} size="sm" />
						{/snippet}
						<p class="text-heading font-semibold tabular-nums">
							{diagnostic.value}
						</p>
						<p class="mt-1 text-caption text-muted-foreground">
							{diagnostic.detail}
						</p>
					</Card>
				{/each}
			</div>
		{/if}
	</PageState>
</PageShell>
