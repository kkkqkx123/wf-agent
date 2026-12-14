<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import CursorPager from '#lib/ui/components/CursorPager.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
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
	import { formatDateTime, formatNumber, formatRelativeTime } from '#lib/utils/format';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { t } from '#lib/i18n';

	const TABS = [
		{ id: 'stream', label: t('page.events.stream') },
		{ id: 'dependencies', label: t('page.events.dependencies') },
		{ id: 'operations', label: t('page.events.operations') },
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

	const eventList = new CursorPagedList<EventRecord>({
		pageSize: EVENTS_PAGE,
		key: (event) => event.id,
		fetch: (cursor, limit) =>
			listEvents({
				limit,
				cursor: cursor ?? undefined,
				executionId: executionFilter.trim() || undefined,
			}),
	});

	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'stream' ? '' : tab,
			execution: executionFilter,
		});
	});

	let dependencies = $state<Dependency[]>([]);
	let diagnostics = $state<Diagnostic[]>([]);
	let segLoading = $state(false);
	/** Background refetch keeps the list mounted; only the first load shows the skeleton. */
	let segRefreshing = $state(false);
	let segError = $state<string | null>(null);

	/** Segment sources already pulled, so a tab loads once. */
	let seenDeps = $state(false);
	let seenOps = $state(false);

	const loading = $derived(tab === 'stream' ? eventList.initialLoading : segLoading);
	const refreshing = $derived(tab === 'stream' ? eventList.refreshing : segRefreshing);
	const loadError = $derived(
		tab === 'stream' ? (eventList.items.length === 0 ? eventList.error : null) : segError,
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
		const pending = current === 'dependencies' ? !seenDeps : !seenOps;
		if (!pending) return;
		// Manual refreshes keep old rows on screen while the refetch runs.
		const background =
			current === 'dependencies' ? dependencies.length > 0 : diagnostics.length > 0;
		if (background) {
			segRefreshing = true;
		} else {
			segLoading = true;
			segError = null;
		}
		try {
			if (current === 'dependencies') {
				seenDeps = true;
				dependencies = await listDependencies();
			} else {
				seenOps = true;
				diagnostics = await getDiagnostics();
			}
		} catch (e) {
			console.error('Failed to load events segment:', e);
			const message = e instanceof Error ? e.message : t('page.events.requestFailed');
			if (background) {
				toasts.error(t('page.events.requestFailed'), message);
			} else {
				segError = message;
			}
		} finally {
			segLoading = false;
			segRefreshing = false;
		}
	}

	function applyExecutionFilter(): void {
		executionFilter = executionDraft.trim();
		void eventList.reload();
	}

	async function loadMoreEvents(): Promise<void> {
		try {
			await eventList.loadMore();
		} catch (e) {
			toasts.error(t('page.events.requestFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	async function reload(): Promise<void> {
		seenDeps = false;
		seenOps = false;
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
			<span class="h-1.5 w-1.5 rounded-full bg-running animate-pulse-dot" aria-hidden="true"></span>
			{t('page.events.streamSubscribed')}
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
		<div class="mb-3 flex flex-wrap items-center gap-2">
			<div class="relative min-w-64 flex-1">
				<Icon
					name="search"
					size={14}
					class="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
				/>
				<Input bind:value={query} placeholder={t('page.events.filterPlaceholder')} class="pl-8" />
			</div>
			<Input
				bind:value={executionDraft}
				placeholder={t('page.events.executionFilterPlaceholder')}
				class="w-56"
				onchange={applyExecutionFilter}
			/>
			<span class="shrink-0 text-caption text-muted-foreground">
				{t('page.events.eventCount', { count: filtered.length })}
			</span>
		</div>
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
				{#if filtered.length === 0}
					<p class="px-3 py-4 text-caption text-muted-foreground">
						{t('page.events.noMatchingDesc')}
					</p>
				{:else}
					<ul class="divide-y divide-border">
						{#each filtered as event (event.id)}
							<li>
								<button
									type="button"
									onclick={() => (expandedId = expandedId === event.id ? null : event.id)}
									class="flex w-full items-center gap-3 px-3 py-2 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
								>
									<span class="w-40 shrink-0 truncate font-mono text-caption">{event.type}</span>
									<span class="min-w-0 flex-1 truncate text-caption text-muted-foreground">
										{event.source}
									</span>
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
										size={13}
										class="shrink-0 text-muted-foreground transition-transform {expandedId ===
										event.id
											? 'rotate-180'
											: ''}"
									/>
								</button>
								{#if expandedId === event.id}
									<div class="animate-panel-in border-t border-border bg-muted/40 px-3 py-2">
										<pre class="overflow-x-auto font-mono text-micro">{event.payload}</pre>
										<p class="mt-1 text-micro text-muted-foreground">
											{formatDateTime(event.at)}
										</p>
									</div>
								{/if}
							</li>
						{/each}
					</ul>
				{/if}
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
				<ul class="divide-y divide-border">
					{#each dependencies as dependency (dependency.id)}
						<li class="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0">
							<div class="min-w-0">
								<p class="truncate text-caption">
									<span class="font-mono">{dependency.caller}</span>
									<Icon name="arrow-right" size={12} class="mx-1 inline text-muted-foreground" />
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
			<div class="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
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

			<Card title={t('page.events.runtimeOperations')} class="mt-3">
				<div class="flex flex-wrap gap-2">
					<Button
						variant="outline"
						size="sm"
						onclick={() => toasts.info(t('page.events.storageDiagnosticsQueued'))}
					>
						<Icon name="database" size={13} />
						{t('page.events.storageDiagnostics')}
					</Button>
					<Button
						variant="outline"
						size="sm"
						onclick={() => toasts.info(t('page.events.systemDiagnosticsQueued'))}
					>
						<Icon name="gauge" size={13} />
						{t('page.events.systemDiagnostics')}
					</Button>
					<Button
						variant="outline"
						size="sm"
						onclick={() => toasts.info(t('page.events.metricsSnapshotQueued'))}
					>
						<Icon name="chart" size={13} />
						{t('page.events.metricsSnapshot')}
					</Button>
					<Button
						variant="outline"
						size="sm"
						onclick={() => toasts.warning(t('page.events.expiryCleanupConfirm'))}
					>
						<Icon name="clock" size={13} />
						{t('page.events.cleanExpired')}
					</Button>
				</div>
			</Card>
		{/if}
	</PageState>
</PageShell>
