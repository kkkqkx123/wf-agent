<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import DataTable from '#lib/ui/components/DataTable.svelte';
	import type { PluginBackendStatusDto } from '#lib/services/insights';
	import type { Column } from '#lib/ui/components/table';
	import PageHeader from '#lib/components/layout/PageHeader.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import {
		exportQuery,
		getQueryResult,
		acknowledgeDeadLetter,
		listDeadLetters,
		listErrorAnalyses,
		listInsightAuditReports,
		listIntegrationStatus,
		listPluginBackends,
		listPerformanceNodes,
		reindexCodeContext,
		retryDeadLetters,
		runQuery,
		type DeadLetterFile,
	} from '#lib/services/insights';
	import type { AuditReport, Diagnostic, ErrorAnalysis, PerfNode, QueryResult } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { message, t } from '#lib/i18n';
	import {
		formatDateTime,
		formatDuration,
		formatNumber,
		formatRelativeTime,
	} from '#lib/utils/format';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';

	const TABS = [
		{ id: 'query', label: message('config.navigation.query') },
		{ id: 'integrations', label: message('page.insights.tabIntegrations') },
		{ id: 'audit', label: message('config.navigation.audit') },
		{ id: 'errors', label: message('config.navigation.errors') },
		{ id: 'performance', label: message('config.navigation.performance') },
	];

	const requestedTab = parseListParams(page.url as unknown as URL).tab;
	let tab = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'query',
	);

	$effect(() => {
		gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'query' ? '' : tab,
		});
	});
	let statement = $state(
		"SELECT execution_id, workflow, status, duration_ms\nFROM executions\nWHERE status != 'completed'\nORDER BY duration_ms DESC\nLIMIT 50;",
	);
	let queryResult = $state<QueryResult>({
		columns: [],
		rows: [],
		elapsedMs: 0,
		truncated: false,
	});
	let queryBusy = $state(false);
	let queryError = $state<string | null>(null);
	let loading = $state(false);
	/** Background refetch keeps tables mounted; only the first load shows the skeleton. */
	let refreshing = $state(false);
	let loadError = $state<string | null>(null);
	let auditReports = $state<AuditReport[]>([]);
	let errorAnalyses = $state<ErrorAnalysis[]>([]);
	let perfNodes = $state<PerfNode[]>([]);
	let integrationRows = $state<Diagnostic[]>([]);
	let pluginBackends = $state<PluginBackendStatusDto[]>([]);
	let deadLetters = $state<DeadLetterFile[]>([]);
	/** One flag for the operator maintenance actions; the status table is read-only. */
	let maintenanceBusy = $state(false);

	/** Segment sources already pulled, so a tab loads once. */
	let seenQuery = $state(false);
	let seenIntegrations = $state(false);
	let seenAudit = $state(false);
	let seenErrors = $state(false);
	let seenPerf = $state(false);

	onMount(() => {
		void loadTab(tab);
	});

	$effect(() => {
		void loadTab(tab);
	});

	async function loadTab(current: string): Promise<void> {
		const seen: Record<string, boolean> = {
			query: seenQuery,
			integrations: seenIntegrations,
			audit: seenAudit,
			errors: seenErrors,
			performance: seenPerf,
		};
		if (seen[current]) return;
		// Manual refreshes keep old rows on screen while the refetch runs.
		// The query tab owns its inline `queryBusy` state and never touches this flag.
		const rowCounts: Record<string, number> = {
			query: queryResult.rows.length,
			integrations: integrationRows.length,
			audit: auditReports.length,
			errors: errorAnalyses.length,
			performance: perfNodes.length,
		};
		const background = rowCounts[current] > 0;
		if (background) {
			refreshing = true;
		} else {
			loading = true;
			loadError = null;
		}
		try {
			if (current === 'query') {
				seenQuery = true;
				queryResult = await getQueryResult();
			} else if (current === 'integrations') {
				seenIntegrations = true;
				// Status and maintenance lists load independently: a dead-letter
				// endpoint hiccup must not blank the status table.
				const [status, letters, backends] = await Promise.allSettled([
					listIntegrationStatus(),
					listDeadLetters(),
					listPluginBackends(),
				]);
				if (status.status === 'fulfilled') {
					integrationRows = status.value;
				} else {
					throw status.reason;
				}
				deadLetters = letters.status === 'fulfilled' ? letters.value : [];
				if (letters.status === 'rejected') {
					console.error('Failed to load code-context dead letters:', letters.reason);
				}
				// A missing plugin snapshot is the normal no-plugins case, so it
				// degrades to an empty list instead of an error toast.
				pluginBackends = backends.status === 'fulfilled' ? backends.value : [];
				if (backends.status === 'rejected') {
					console.error('Failed to load plugin integration backends:', backends.reason);
				}
			} else if (current === 'audit') {
				seenAudit = true;
				auditReports = await listInsightAuditReports();
			} else if (current === 'errors') {
				seenErrors = true;
				errorAnalyses = await listErrorAnalyses();
			} else {
				seenPerf = true;
				perfNodes = await listPerformanceNodes();
			}
		} catch (e) {
			console.error('Failed to load insights segment:', e);
			const message = e instanceof Error ? e.message : t('page.insights.loadFailed');
			if (background) {
				toasts.error(t('page.insights.loadFailed'), message);
			} else {
				loadError = message;
			}
		} finally {
			loading = false;
			refreshing = false;
		}
	}

	async function reload(): Promise<void> {
		seenQuery = false;
		seenIntegrations = false;
		seenAudit = false;
		seenErrors = false;
		seenPerf = false;
		await loadTab(tab);
	}

	async function runAdhocQuery(): Promise<void> {
		queryBusy = true;
		queryError = null;
		try {
			queryResult = await runQuery({ limit: 50 });
			seenQuery = true;
			toasts.success(t('page.insights.defaultScopeExecuted'));
		} catch (e) {
			queryError = e instanceof Error ? e.message : t('page.insights.queryFailed');
			toasts.error(t('page.insights.queryFailedTitle'), e instanceof Error ? e.message : undefined);
		} finally {
			queryBusy = false;
		}
	}

	async function exportAdhocQuery(): Promise<void> {
		try {
			await exportQuery({ expressions: [], format: 'csv', limit: 50 });
			toasts.success(t('page.insights.exportQueued'));
		} catch (e) {
			toasts.error(t('page.insights.exportFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	/** Reload the integration tab in place after a maintenance action lands. */
	async function refreshIntegrations(): Promise<void> {
		try {
			integrationRows = await listIntegrationStatus();
			deadLetters = await listDeadLetters();
			pluginBackends = await listPluginBackends();
		} catch (e) {
			toasts.error(t('page.insights.actionFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	async function runReindex(): Promise<void> {
		maintenanceBusy = true;
		try {
			const view = await reindexCodeContext();
			toasts.success(t('page.insights.reindexQueued'), view.detail);
			await refreshIntegrations();
		} catch (e) {
			toasts.error(t('page.insights.actionFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			maintenanceBusy = false;
		}
	}

	async function retryDeadLetterFiles(files: string[]): Promise<void> {
		maintenanceBusy = true;
		try {
			const action = await retryDeadLetters(files);
			if (action.success) {
				toasts.success(t('page.insights.actionDone'), action.message);
			} else {
				toasts.warning(t('page.insights.actionRefused'), action.message);
			}
			await refreshIntegrations();
		} catch (e) {
			toasts.error(t('page.insights.actionFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			maintenanceBusy = false;
		}
	}

	async function acknowledgeDeadLetterFile(file: DeadLetterFile): Promise<void> {
		maintenanceBusy = true;
		try {
			const action = await acknowledgeDeadLetter(file.file_path);
			if (action.success) {
				toasts.success(t('page.insights.actionDone'), action.message);
			} else {
				toasts.warning(t('page.insights.actionRefused'), action.message);
			}
			await refreshIntegrations();
		} catch (e) {
			toasts.error(t('page.insights.actionFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			maintenanceBusy = false;
		}
	}

	const rowColumns = $derived<Column<Record<string, string | number | null>>[]>(
		queryResult.columns.map((column) => ({
			key: column,
			header: column,
			text: (row) => (row[column] === null ? '—' : String(row[column])),
		})),
	);

	const auditColumns: Column<AuditReport>[] = [
		{
			key: 'execution',
			header: t('page.insights.columnExecution'),
			text: (row) => row.executionId,
		},
		{
			key: 'status',
			header: t('page.insights.columnStatus'),
			text: (row) => row.status,
		},
		{
			key: 'nodes',
			header: t('page.insights.columnNodes'),
			align: 'right',
			text: (row) => formatNumber(row.nodes),
		},
		{
			key: 'duration',
			header: t('page.insights.columnDuration'),
			align: 'right',
			text: (row) => formatDuration(row.durationMs),
		},
		{
			key: 'tools',
			header: t('page.insights.columnToolCalls'),
			align: 'right',
			text: (row) => formatNumber(row.toolCalls),
		},
		{
			key: 'llm',
			header: t('page.insights.columnLlmCalls'),
			align: 'right',
			text: (row) => formatNumber(row.llmCalls),
		},
		{
			key: 'generated',
			header: t('page.insights.columnGenerated'),
			text: (row) => formatRelativeTime(row.generatedAt),
		},
	];

	const errorColumns: Column<ErrorAnalysis>[] = [
		{
			key: 'category',
			header: t('page.insights.columnCategory'),
			text: (row) => row.category,
		},
		{
			key: 'rootCause',
			header: t('page.insights.columnRootCause'),
			text: (row) => row.rootCause,
		},
		{
			key: 'count',
			header: t('page.insights.columnCount'),
			align: 'right',
			text: (row) => formatNumber(row.occurrences),
		},
		{
			key: 'first',
			header: t('page.insights.columnFirstSeen'),
			text: (row) => formatDateTime(row.firstSeen),
		},
		{
			key: 'last',
			header: t('page.insights.columnLastSeen'),
			text: (row) => formatRelativeTime(row.lastSeen),
		},
		{
			key: 'status',
			header: t('page.insights.columnState'),
			text: (row) => row.status,
		},
	];

	const integrationColumns: Column<Diagnostic>[] = [
		{
			key: 'name',
			header: t('page.insights.columnIntegration'),
			text: (row) => row.name,
		},
		{
			key: 'status',
			header: t('page.insights.columnState'),
			cell: integrationStatusCell,
		},
		{
			key: 'value',
			header: t('page.insights.columnValue'),
			text: (row) => row.value,
		},
		{
			key: 'detail',
			header: t('page.insights.columnDetail'),
			text: (row) => row.detail,
			cellClass: 'text-caption text-muted-foreground',
		},
	];

	function emptyCopyFor(current: string): {
		title: string;
		description: string;
	} {
		if (current === 'integrations') {
			return {
				title: t('page.insights.noIntegrations'),
				description: t('page.insights.noIntegrationsDesc'),
			};
		}
		if (current === 'audit') {
			return {
				title: t('page.insights.noAuditReports'),
				description: t('page.insights.noAuditReportsDesc'),
			};
		}
		if (current === 'errors') {
			return {
				title: t('page.insights.noErrorAnalysis'),
				description: t('page.insights.noErrorAnalysisDesc'),
			};
		}
		return {
			title: t('page.insights.noPerformanceData'),
			description: t('page.insights.noPerformanceDataDesc'),
		};
	}

	const segmentEmpty = $derived(
		tab === 'audit'
			? auditReports.length === 0
			: tab === 'errors'
				? errorAnalyses.length === 0
				: tab === 'integrations'
					? integrationRows.length === 0
					: perfNodes.length === 0,
	);

	const segmentCopy = $derived(emptyCopyFor(tab));
</script>

<div class="page-container flex h-full min-h-0 flex-col">
	<PageHeader title={t('page.insights.title')}>
		{#snippet actions()}
			{#if refreshing}
				<span class="flex items-center gap-1 text-muted-foreground" role="status">
					<Icon name="loader" size={12} class="animate-spin" />
				</span>
			{/if}
			<IconButton icon="refresh" label={t('common.refresh')} onclick={() => void reload()} />
			<Button variant="outline" size="sm" onclick={() => void exportAdhocQuery()}>
				<Icon name="download" size={13} />
				Export
			</Button>
		{/snippet}
	</PageHeader>

	<Segmented items={TABS} bind:value={tab} class="page-content" panelId="insights-panel" />

	<div
		id="insights-panel"
		role="tabpanel"
		aria-label={t('page.insights.sections')}
		class="min-h-0 flex-1 overflow-y-auto page-content py-3"
	>
		{#if tab === 'query'}
			<div class="space-y-3">
				<Card title={t('page.insights.adhocQuery')}>
					<Textarea bind:value={statement} class="min-h-28 font-mono text-caption" />
					<p class="mt-1 text-micro text-muted-foreground">
						The statement box is a local draft. The query endpoint takes structured filters, so Run
						executes the default execution scope and reports that scope only until statement
						execution lands.
					</p>
					<div class="mt-2 flex items-center gap-2">
						<Button size="sm" disabled={queryBusy} onclick={() => void runAdhocQuery()}>
							<Icon name="play" size={13} />
							{queryBusy ? t('page.insights.running') : t('page.insights.runQuery')}
						</Button>
						<Button variant="ghost" size="sm" onclick={() => (statement = '')}
							>{t('page.insights.clear')}</Button
						>
						<span class="ml-auto text-micro tabular-nums text-muted-foreground">
							{queryResult.elapsedMs} ms
							{queryResult.truncated ? '· truncated' : ''}
						</span>
					</div>
				</Card>

				<Card
					title={t('page.insights.result')}
					description="{formatNumber(queryResult.rows.length)} rows"
					bodyClass="p-0"
				>
					<PageState
						loading={queryBusy}
						error={queryError}
						empty={queryResult.rows.length === 0}
						emptyTitle={t('page.insights.noRows')}
						emptyDescription={t('page.insights.runDefaultScope')}
					>
						<DataTable
							columns={rowColumns}
							rows={queryResult.rows}
							rowKey={(row) =>
								String(row.execution_id ?? row.id ?? JSON.stringify(row).slice(0, 48))}
							dense
						/>
					</PageState>
				</Card>
			</div>
		{:else}
			<PageState
				{loading}
				error={loadError}
				empty={segmentEmpty}
				emptyTitle={segmentCopy.title}
				emptyDescription={segmentCopy.description}
				onretry={() => void reload()}
			>
				{#if tab === 'audit'}
					<Card title={t('page.insights.auditReports')} bodyClass="p-0">
						<DataTable
							columns={auditColumns}
							rows={auditReports}
							rowKey={(row) => row.id}
							emptyDescription={t('page.insights.auditNoAggregator')}
						/>
					</Card>
					<div class="mt-3 flex flex-wrap gap-2">
						{#each auditReports.slice(0, 3) as report (report.id)}
							<Card class="min-w-56 flex-1" title={report.executionId}>
								<div class="flex items-center justify-between gap-2">
									<StatusBadge status={report.status} size="sm" />
									<span class="text-micro text-muted-foreground">
										{formatRelativeTime(report.generatedAt)}
									</span>
								</div>
								<p class="mt-2 text-caption text-muted-foreground">
									{formatNumber(report.nodes)} nodes · {formatNumber(report.toolCalls)} tool calls
								</p>
								{#snippet footer()}
									<Button variant="ghost" size="sm" href="/insights"
										>{t('page.insights.openReport')}</Button
									>
								{/snippet}
							</Card>
						{/each}
					</div>
				{:else if tab === 'errors'}
					<Card title={t('page.insights.errorAnalysis')} bodyClass="p-0">
						<DataTable
							columns={errorColumns}
							rows={errorAnalyses}
							rowKey={(row) => row.id}
							emptyDescription={t('page.insights.errorNoAggregator')}
						/>
					</Card>
					<div class="mt-3 grid gap-3 lg:grid-cols-2">
						{#each errorAnalyses.slice(0, 2) as error (error.id)}
							<Card title={error.category}>
								{#snippet actions()}
									<StatusBadge status={error.status} size="sm" />
								{/snippet}
								<p class="text-caption">{error.rootCause}</p>
								<div class="mt-2 flex flex-wrap items-center gap-1.5">
									{#if error.similar.length > 0}
										<span class="text-micro text-muted-foreground"
											>{t('page.insights.similarLabel')}</span
										>
										{#each error.similar as id (id)}
											<Badge variant="outline">{id}</Badge>
										{/each}
									{:else}
										<span class="text-micro text-muted-foreground"
											>{t('page.insights.noSimilarErrors')}</span
										>
									{/if}
								</div>
							</Card>
						{/each}
					</div>
				{:else if tab === 'integrations'}
					<Card
						title={t('page.insights.integrations')}
						description={t('page.insights.integrationsDesc')}
						bodyClass="p-0"
					>
						<DataTable
							columns={integrationColumns}
							rows={integrationRows}
							rowKey={(row) => row.name}
							dense
						/>
					</Card>
					{#if pluginBackends.length > 0}
						<Card
							title={t('page.insights.pluginBackends')}
							description="{formatNumber(pluginBackends.length)} backends"
							bodyClass="p-0"
						>
							<div class="divide-y">
								{#each pluginBackends as backend (`${backend.plugin_id}/${backend.backend}`)}
									<div class="flex flex-wrap items-center gap-2 p-3">
										<span class="font-mono text-caption">
											{backend.plugin_id}/{backend.backend}
										</span>
										<Badge variant={backend.running ? 'neutral' : 'warning'}>
											{backend.running
												? t('page.insights.pluginBackendRunning')
												: t('page.insights.pluginBackendStopped')}
										</Badge>
										<span class="ml-auto truncate font-mono text-micro text-muted-foreground">
											{backend.transport}
											{backend.endpoint ?? ''}
										</span>
									</div>
								{/each}
							</div>
						</Card>
					{/if}
					<Card
						title={t('page.insights.deadLetters')}
						description="{formatNumber(deadLetters.length)} files"
						bodyClass="p-0"
					>
						{#if deadLetters.length === 0}
							<p class="p-4 text-caption text-muted-foreground">
								{t('page.insights.noDeadLetters')}
							</p>
						{:else}
							<div class="divide-y">
								{#each deadLetters as file (file.file_path)}
									<div class="flex flex-wrap items-center gap-2 p-3">
										<span class="truncate font-mono text-caption">{file.file_path}</span>
										<span class="shrink-0 text-micro text-muted-foreground">
											{formatRelativeTime(file.updated_at)} · v{file.version}
										</span>
										<div class="ml-auto flex flex-wrap items-center gap-1.5">
											{#each file.modules as entry (entry.module)}
												<Badge variant={entry.acknowledged ? 'neutral' : 'warning'}>
													{entry.module}{entry.acknowledged ? ' · ack' : ''}
												</Badge>
											{/each}
											<Button
												variant="outline"
												size="sm"
												disabled={maintenanceBusy}
												onclick={() => void retryDeadLetterFiles([file.file_path])}
											>
												{t('page.insights.retry')}
											</Button>
											<Button
												variant="ghost"
												size="sm"
												disabled={maintenanceBusy}
												onclick={() => void acknowledgeDeadLetterFile(file)}
											>
												{t('page.insights.acknowledge')}
											</Button>
										</div>
									</div>
								{/each}
							</div>
						{/if}
						{#snippet footer()}
							<div class="flex items-center gap-2">
								<Button
									variant="outline"
									size="sm"
									disabled={maintenanceBusy}
									onclick={() => void retryDeadLetterFiles([])}
								>
									{t('page.insights.retryAll')}
								</Button>
								<Button
									variant="outline"
									size="sm"
									disabled={maintenanceBusy}
									onclick={() => void runReindex()}
								>
									{t('page.insights.reindex')}
								</Button>
							</div>
						{/snippet}
					</Card>
				{:else}
					<Card title={t('page.insights.nodePerformance')}>
						<ul class="space-y-3">
							{#each perfNodes as node (node.node)}
								<li>
									<div class="flex items-center justify-between gap-3 text-caption">
										<span class="truncate font-mono">{node.node}</span>
										<span class="shrink-0 tabular-nums text-muted-foreground">
											{formatDuration(node.avgMs)} avg · {formatDuration(node.p95Ms)} p95
										</span>
									</div>
									<div class="mt-1 flex items-center gap-2">
										<span class="h-1.5 flex-1 overflow-hidden rounded-full bg-muted">
											<span
												class="block h-full rounded-full bg-chart-1"
												style:width="{node.share * 100}%"
											></span>
										</span>
										<span
											class="w-10 shrink-0 text-right text-micro tabular-nums text-muted-foreground"
										>
											{Math.round(node.share * 100)}%
										</span>
									</div>
								</li>
							{/each}
						</ul>
					</Card>
				{/if}
			</PageState>
		{/if}
	</div>
</div>

{#snippet integrationStatusCell(row: Diagnostic)}
	<StatusBadge status={row.status} size="sm" />
{/snippet}
