<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import CursorPager from '#lib/ui/components/CursorPager.svelte';
	import FilterBar from '#lib/ui/components/FilterBar.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import DataTable from '#lib/ui/components/DataTable.svelte';
	import type { Column } from '#lib/ui/components/table';
	import JsonEditor from '#lib/ui/components/JsonEditor.svelte';
	import { jsonErrorLine } from '#lib/services/templates';
	import {
		cleanupTriggerExecutions,
		listTriggerExecutions,
		fireHook,
	} from '#lib/services/triggers';
	import type { TriggerRecord } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { OffsetPagedList } from '#lib/stores/paged-list.svelte';
	import { t, message } from '#lib/i18n';
	import { formatDuration, formatRelativeTime } from '#lib/utils/format';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { watchListInvalidation } from '#lib/services/list-invalidation';

	const TABS = [
		{ id: 'records', label: message('page.triggers.recordsTab') },
		{ id: 'hooks', label: message('page.triggers.hooksTab') },
	];

	const initial = parseListParams(page.url as unknown as URL);

	const requestedTab = initial.tab;
	let tab = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'records',
	);

	let recordTrigger = $state(initial.trigger ?? '');
	let recordOutcome = $state(
		['completed', 'failed', 'abandoned'].includes(initial.outcome ?? '')
			? (initial.outcome ?? '')
			: '',
	);
	let recordExecution = $state(initial.execution ?? '');
	let recordWorkflow = $state(initial.workflow ?? '');
	const TRIGGERS_PAGE = 50;

	const recordList = new OffsetPagedList<TriggerRecord>({
		pageSize: TRIGGERS_PAGE,
		key: (record) => record.id,
		fetch: (offset, limit) =>
			listTriggerExecutions({
				limit,
				offset,
				triggerName: recordTrigger.trim() || undefined,
				executionId: recordExecution.trim() || undefined,
				workflowId: recordWorkflow.trim() || undefined,
				outcome: recordOutcome || undefined,
			}),
	});

	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'records' ? '' : tab,
			trigger: recordTrigger.trim(),
			outcome: recordOutcome,
			execution: recordExecution.trim(),
			workflow: recordWorkflow.trim(),
		});
	});

	let hookName = $state('');
	let payload = $state('{\n  "repo": "wf-agent",\n  "branch": "main"\n}');
	let payloadError = $state<string | null>(null);
	let payloadEditor = $state<{ scrollToLine: (line: number) => void } | null>(null);
	let dispatchBusy = $state(false);
	let lastDispatch = $state<string | null>(null);
	let cleanupBusy = $state(false);

	const payloadErrorLine = $derived(payloadError ? jsonErrorLine(payload, payloadError) : null);
	const recordsLoading = $derived(recordList.initialLoading);
	const recordsError = $derived(recordList.items.length === 0 ? recordList.error : null);
	/** Background refetch keeps tables mounted; only the first load shows the skeleton. */
	const refreshing = $derived(tab === 'records' ? recordList.refreshing : false);

	let triggerUpdates = $state(false);
	let stopTriggerLive: (() => void) | null = null;

	onMount(() => {
		stopTriggerLive = watchListInvalidation({
			onDirty: () => {
				if (recordList.loading || recordList.refreshing || tab !== 'records') {
					triggerUpdates = true;
					return;
				}
				if (typeof document !== 'undefined' && document.hidden) {
					triggerUpdates = true;
					return;
				}
				// Background activity waits for user confirmation so the
				// table, selection and focus stay put until Refresh.
				triggerUpdates = true;
			},
		});
	});

	onDestroy(() => {
		stopTriggerLive?.();
		stopTriggerLive = null;
	});

	// Load the active segment on each tab switch. `untrack` keeps list state
	// writes from re-triggering the effect while a fetch is in flight.
	$effect(() => {
		const current = tab;
		untrack(() => {
			void loadTab(current);
		});
	});

	async function loadTab(current: string): Promise<void> {
		if (current === 'records') {
			await recordList.reload();
			if (recordList.error && recordList.items.length > 0) {
				toasts.error(t('page.triggers.recordsLoadFailed'), recordList.error);
			}
		}
	}

	async function reloadRecords(): Promise<void> {
		await recordList.reload();
		if (recordList.error && recordList.items.length > 0) {
			toasts.error(t('page.triggers.recordsLoadFailed'), recordList.error);
		}
	}

	async function loadMoreRecords(): Promise<void> {
		try {
			await recordList.loadMore();
		} catch (e) {
			toasts.error(
				t('page.triggers.recordsLoadFailed'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function reload(): Promise<void> {
		triggerUpdates = false;
		await loadTab(tab);
	}

	async function runCleanup(): Promise<void> {
		cleanupBusy = true;
		try {
			const removed = await cleanupTriggerExecutions();
			toasts.success(t('page.triggers.cleanedUp', { count: removed }));
			await recordList.reload();
		} catch (e) {
			toasts.error(t('page.triggers.cleanupFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			cleanupBusy = false;
		}
	}

	async function dispatch(): Promise<void> {
		if (!hookName || dispatchBusy) return;
		let parsed: unknown;
		try {
			parsed = JSON.parse(payload);
			payloadError = null;
		} catch (e) {
			payloadError = e instanceof Error ? e.message : t('page.triggers.invalidJson');
			return;
		}
		dispatchBusy = true;
		try {
			const result = await fireHook(hookName, parsed);
			lastDispatch = t('page.triggers.dispatched', {
				hook: hookName,
				status: result.status,
			});
			toasts.success(lastDispatch);
		} catch (e) {
			lastDispatch = null;
			toasts.error(t('page.triggers.dispatchFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			dispatchBusy = false;
		}
	}

	const OUTCOME_OPTIONS = [
		{ value: 'completed', label: t('domain.runs.statusCompleted') },
		{ value: 'failed', label: t('domain.runs.statusFailed') },
		{ value: 'abandoned', label: t('page.triggers.outcomeAbandoned') },
	];

	function openRecord(record: TriggerRecord): void {
		if (!record.executionId) return;
		void goto(resolve('/executions/[id]', { id: record.executionId }));
	}

	const recordColumns: Column<TriggerRecord>[] = [
		{
			key: 'trigger',
			header: t('page.triggers.columnTrigger'),
			text: (record) => record.triggerName,
			cellClass: 'font-mono text-caption',
		},
		{
			key: 'type',
			header: t('page.triggers.columnType'),
			text: (record) => record.triggerType || '—',
			cellClass: 'text-caption text-muted-foreground',
		},
		{
			key: 'event',
			header: t('page.triggers.columnEvent'),
			text: (record) => record.event || '—',
			cellClass: 'font-mono text-caption text-muted-foreground',
		},
		{
			key: 'workflow',
			header: t('page.triggers.columnWorkflow'),
			text: (record) => record.workflowId || '—',
			cellClass: 'font-mono text-caption text-muted-foreground',
		},
		{
			key: 'execution',
			header: t('page.triggers.columnExecution'),
			text: (record) => record.executionId || '—',
			cellClass: 'font-mono text-caption text-muted-foreground',
		},
		{
			key: 'outcome',
			header: t('page.triggers.columnOutcome'),
			cell: recordStatusCell,
		},
		{
			key: 'duration',
			header: t('page.triggers.columnDuration'),
			align: 'right',
			text: (record) =>
				record.executionTimeMs > 0 ? formatDuration(record.executionTimeMs) : '—',
			cellClass: 'tabular-nums text-caption text-muted-foreground',
		},
		{
			key: 'fired',
			header: t('page.triggers.columnFired'),
			align: 'right',
			text: (record) => formatRelativeTime(record.triggeredAt),
			cellClass: 'text-caption text-muted-foreground',
		},
	];
</script>

<PageShell
	title={t('page.triggers.title')}
	contentId="triggers-panel"
	{refreshing}
	onrefresh={() => void reload()}
>
	{#snippet actions()}
		<ConfirmButton
			label={t('page.triggers.cleanup')}
			confirmLabel={t('page.triggers.cleanupConfirm')}
			cancelLabel={t('page.executionDetail.keep')}
			icon="trash"
			disabled={cleanupBusy}
			requireText={t('page.triggers.cleanupPhrase')}
			requireTextLabel={t('page.triggers.cleanupPrompt')}
			onconfirm={() => void runCleanup()}
		/>
	{/snippet}

	{#snippet tabs(panelId: string)}
		<Segmented items={TABS} bind:value={tab} {panelId} />
	{/snippet}

	{#if triggerUpdates && tab === 'records'}
		<div class="mb-3 flex items-center justify-between gap-2 surface px-3 py-2">
			<span class="text-caption text-muted-foreground">
				{t('page.triggers.newActivity')}
			</span>
			<Button
				size="sm"
				variant="outline"
				onclick={() => {
					triggerUpdates = false;
					void recordList.reload();
				}}
			>
				{t('common.refresh')}
			</Button>
		</div>
	{/if}
	{#if tab === 'records'}
		<FilterBar
			bind:query={recordTrigger}
			bind:status={recordOutcome}
			statusOptions={OUTCOME_OPTIONS}
			placeholder={t('page.triggers.filterPlaceholder')}
			class="mb-3"
			onquerychange={() => void reloadRecords()}
			onstatuschange={() => void reloadRecords()}
		>
			{#snippet trailing()}
				<Input
					bind:value={recordExecution}
					placeholder={t('page.triggers.filterExecution')}
					class="w-48"
					onchange={() => void reloadRecords()}
				/>
				<Input
					bind:value={recordWorkflow}
					placeholder={t('page.triggers.filterWorkflow')}
					class="w-48"
					onchange={() => void reloadRecords()}
				/>
				<span class="text-caption tabular-nums text-muted-foreground">
					{t('page.triggers.recordsShown', { count: recordList.items.length })}
				</span>
			{/snippet}
		</FilterBar>
		<PageState
			loading={recordsLoading}
			error={recordsError}
			errorTitle={t('page.triggers.recordsLoadFailed')}
			empty={recordList.items.length === 0}
			emptyTitle={t('page.triggers.noRecords')}
			emptyDescription={t('page.triggers.noRecordsDesc')}
			skeleton="table"
			onretry={() => void reloadRecords()}
		>
			<Card bodyClass="p-0">
				<DataTable
					columns={recordColumns}
					rows={recordList.items}
					rowKey={(record) => record.id}
					onrowclick={openRecord}
					virtualize={false}
				/>
			</Card>
		</PageState>
		<CursorPager
			shown={recordList.items.length}
			hasMore={recordList.hasMore}
			loading={recordList.loadingMore}
			pageSize={TRIGGERS_PAGE}
			onloadmore={() => void loadMoreRecords()}
			class="mt-3 surface"
		/>
	{:else}
		<Card title={t('page.triggers.dispatchPayload')}>
			<div class="space-y-2">
				<Input
					label={t('page.triggers.hookName')}
					bind:value={hookName}
					placeholder={t('page.triggers.hookNameManual')}
				/>
				<p class="text-micro text-muted-foreground">{t('page.triggers.manualMode')}</p>
				<div>
					<span class="mb-1 block text-caption text-muted-foreground"
						>{t('page.triggers.payload')}</span
					>
					<JsonEditor
						bind:this={payloadEditor}
						bind:value={payload}
						errorLine={payloadErrorLine}
						placeholder={'{\n  "repo": "wf-agent"\n}'}
						label={t('page.triggers.hookPayload')}
						minHeight="10rem"
					/>
				</div>
				{#if payloadError}
					<div
						class="flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1.5"
					>
						<p class="text-caption text-destructive">
							{t('page.triggers.syntaxError', {
								line: payloadErrorLine ? ` (${payloadErrorLine})` : '',
								error: payloadError,
							})}
						</p>
						{#if payloadErrorLine}
							<Button
								variant="ghost"
								size="sm"
								onclick={() => payloadEditor?.scrollToLine(payloadErrorLine ?? 1)}
							>
								{t('page.resources.toolRun.goToLine')}
							</Button>
						{/if}
					</div>
				{/if}
				<div class="flex items-center gap-2">
					<Button
						size="sm"
						disabled={dispatchBusy || !hookName.trim()}
						onclick={() => void dispatch()}
					>
						<Icon name="zap" size={13} />
						{dispatchBusy ? t('page.triggers.sending') : t('page.triggers.sendTest')}
					</Button>
				</div>
				{#if lastDispatch}
					<p class="rounded-md border border-border bg-muted/40 px-2 py-1.5 text-caption">
						{lastDispatch}
					</p>
				{/if}
			</div>
		</Card>
	{/if}
</PageShell>

{#snippet recordStatusCell(record: TriggerRecord)}
	<div class="flex items-center gap-1.5">
		<StatusBadge status={record.outcome} size="sm" />
		{#if record.error}
			<span class="max-w-40 truncate text-micro text-destructive" title={record.error}>
				{record.error}
			</span>
		{/if}
	</div>
{/snippet}
