<script lang="ts">
	import { onMount } from 'svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import DataTable from '#lib/ui/components/DataTable.svelte';
	import type { Column } from '#lib/ui/components/table';
	import Input from '#lib/ui/components/Input.svelte';
	import { ApiHttpError, ERROR_CODES } from '#lib/api/envelope';
	import { t } from '#lib/i18n';
	import { toasts } from '#lib/stores/toast.svelte';
	import {
		deleteRagSource,
		ingestRagSource,
		ragDiagnose,
		ragPreview,
		ragSources,
		ragStats,
		reindexRagSource,
		type RagPreviewHit,
		type RagSourceStatusEntry,
		type RagStats,
	} from '#lib/services/rag';

	let collection = $state('kb');
	let namespace = $state('kb');
	let stats = $state<RagStats | null>(null);
	let sources = $state<RagSourceStatusEntry[]>([]);
	let unavailable = $state(false);
	let loadError = $state<string | null>(null);
	let loading = $state(true);

	let query = $state('');
	let topK = $state('5');
	let excerptChars = $state('200');
	let hits = $state<RagPreviewHit[]>([]);
	let causes = $state<string[]>([]);
	let previewed = $state(false);
	/** Separate in-flight guards: overlapping runs would race the shared
	 * query inputs and interleave result updates out of order. */
	let previewBusy = $state(false);
	let diagnoseBusy = $state(false);

	let source = $state('');
	let uri = $state('');
	let kind = $state('url');
	let converter = $state('');
	let options = $state('');
	let force = $state(false);
	let busy = $state(false);

	const scope = () => ({ collection, namespace });

	function isUnavailable(err: unknown): boolean {
		return (
			err instanceof ApiHttpError &&
			(err.code === ERROR_CODES.serviceUnavailable || err.status === 503)
		);
	}

	function messageOf(err: unknown): string {
		return err instanceof Error ? err.message : String(err);
	}

	async function load(): Promise<void> {
		loadError = null;
		unavailable = false;
		const [statsResult, sourcesResult] = await Promise.allSettled([
			ragStats(scope()),
			ragSources(scope()),
		]);
		if (statsResult.status === 'fulfilled') {
			stats = statsResult.value;
		} else if (isUnavailable(statsResult.reason)) {
			unavailable = true;
		} else {
			loadError = messageOf(statsResult.reason);
		}
		if (sourcesResult.status === 'fulfilled') {
			sources = sourcesResult.value;
		} else if (isUnavailable(sourcesResult.reason)) {
			unavailable = true;
		} else {
			loadError = messageOf(sourcesResult.reason);
		}
		loading = false;
	}

	function boundedInt(raw: string, fallback: number, max: number): number {
		const value = Math.trunc(Number(raw));
		if (!Number.isFinite(value) || value < 1) return fallback;
		return Math.min(value, max);
	}

	async function preview(): Promise<void> {
		if (previewBusy || diagnoseBusy) return;
		previewBusy = true;
		previewed = true;
		hits = [];
		try {
			hits = await ragPreview({
				...scope(),
				query,
				top_k: boundedInt(topK, 5, 50),
				excerpt_chars: boundedInt(excerptChars, 200, 4000),
			});
		} catch (err) {
			toasts.error(t('page.rag.actionFailed', { message: messageOf(err) }));
		} finally {
			previewBusy = false;
		}
	}

	async function diagnose(): Promise<void> {
		if (previewBusy || diagnoseBusy) return;
		diagnoseBusy = true;
		causes = [];
		try {
			const result = await ragDiagnose({
				query,
				top_k: boundedInt(topK, 5, 50),
				collection,
				namespace,
			});
			causes = result.likely_causes;
		} catch (err) {
			toasts.error(t('page.rag.actionFailed', { message: messageOf(err) }));
		} finally {
			diagnoseBusy = false;
		}
	}

	function parseOptions(): Record<string, unknown> {
		if (!options.trim()) return {};
		return JSON.parse(options) as Record<string, unknown>;
	}

	async function runAction(action: () => Promise<string>): Promise<void> {
		busy = true;
		try {
			toasts.success(await action());
			await load();
		} catch (err) {
			toasts.error(t('page.rag.actionFailed', { message: messageOf(err) }));
		} finally {
			busy = false;
		}
	}

	function ingest(): Promise<string> {
		return ingestRagSource({
			source,
			uri,
			kind,
			collection,
			namespace,
			converter: converter.trim() || null,
			options: parseOptions(),
			force,
		}).then((result) => t('page.rag.ingested', { source: result.source, chunks: result.chunks }));
	}

	function refOf(entry: RagSourceStatusEntry) {
		return {
			source: entry.state.source,
			collection: entry.state.collection,
			namespace: entry.state.namespace,
		};
	}

	function reindex(entry: RagSourceStatusEntry): Promise<string> {
		return reindexRagSource(refOf(entry)).then((result) =>
			t('page.rag.ingested', { source: result.source, chunks: result.chunks }),
		);
	}

	function remove(entry: RagSourceStatusEntry): Promise<string> {
		return deleteRagSource(refOf(entry)).then((count) => t('page.rag.deleted', { count }));
	}

	const sourceColumns: Column<RagSourceStatusEntry>[] = [
		{
			key: 'source',
			header: t('page.rag.source'),
			text: (entry) => entry.state.source,
			cellClass: 'font-mono text-foreground',
		},
		{
			key: 'kind',
			header: t('page.rag.kind'),
			text: (entry) => entry.state.kind,
		},
		{
			key: 'uri',
			header: t('page.rag.uri'),
			text: (entry) => entry.state.uri,
			cellClass: 'max-w-64 truncate font-mono',
		},
		{
			key: 'status',
			header: t('page.rag.status'),
			cell: sourceStatusCell,
		},
		{
			key: 'chunks',
			header: t('page.rag.chunks'),
			align: 'right',
			text: (entry) => String(entry.state.chunks),
			cellClass: 'tabular-nums',
		},
		{
			key: 'points',
			header: t('page.rag.points'),
			align: 'right',
			text: (entry) => String(entry.point_count),
			cellClass: 'tabular-nums',
		},
		{
			key: 'actions',
			header: '',
			card: 'actions',
			cell: sourceActionsCell,
		},
	];

	onMount(() => {
		void load();
	});
</script>

<PageShell title={t('page.rag.title')} onrefresh={() => void load()}>
	<PageState
		{loading}
		error={unavailable ? t('page.rag.unavailable') : loadError}
		errorTitle={t('page.rag.loadFailed')}
		onretry={() => void load()}
	>
		<div class="space-y-4">
			<Card title={t('page.rag.scope')}>
				<div class="flex flex-wrap items-end gap-3">
					<div class="w-48">
						<Input label={t('page.rag.collection')} bind:value={collection} size="sm" />
					</div>
					<div class="w-48">
						<Input label={t('page.rag.namespace')} bind:value={namespace} size="sm" />
					</div>
					<Button size="sm" onclick={() => void load()}>{t('page.rag.refresh')}</Button>
				</div>
			</Card>

			<div class="grid gap-4 lg:grid-cols-2">
				<Card title={t('page.rag.stats')}>
					{#if stats}
						<dl class="grid grid-cols-2 gap-3 text-caption">
							<div>
								<dt class="text-muted-foreground">{t('page.rag.collection')}</dt>
								<dd class="font-mono text-foreground">{stats.collection}</dd>
							</div>
							<div>
								<dt class="text-muted-foreground">{t('page.rag.namespace')}</dt>
								<dd class="font-mono text-foreground">{stats.namespace}</dd>
							</div>
							<div>
								<dt class="text-muted-foreground">{t('page.rag.points')}</dt>
								<dd class="tabular-nums text-foreground">{stats.point_count}</dd>
							</div>
							<div>
								<dt class="text-muted-foreground">{t('page.rag.keywordPoints')}</dt>
								<dd class="tabular-nums text-foreground">
									{stats.keyword_point_count ?? '—'}
								</dd>
							</div>
						</dl>
					{:else}
						<p class="text-caption text-muted-foreground">—</p>
					{/if}
				</Card>

				<Card title={t('page.rag.addSource')}>
					<div class="space-y-3">
						<div class="grid gap-2 sm:grid-cols-2">
							<Input label={t('page.rag.sourceId')} bind:value={source} size="sm" />
							<Input label={t('page.rag.kind')} bind:value={kind} size="sm" />
						</div>
						<Input label={t('page.rag.sourceUri')} bind:value={uri} size="sm" />
						<details class="rounded-md border border-border px-3 py-2">
							<summary class="cursor-pointer text-caption font-medium text-muted-foreground">
								{t('page.rag.advancedOptions')}
							</summary>
							<div class="mt-3 space-y-3">
								<Input label={t('page.rag.converter')} bind:value={converter} size="sm" />
								<Input label={t('page.rag.options')} bind:value={options} size="sm" />
								<Checkbox bind:checked={force} label={t('page.rag.force')} />
							</div>
						</details>
						<Button
							size="sm"
							disabled={busy || !source.trim() || !uri.trim() || !kind.trim()}
							onclick={() => void runAction(ingest)}
						>
							{busy ? t('page.rag.busy') : t('page.rag.submit')}
						</Button>
					</div>
				</Card>
			</div>

			<Card title={t('page.rag.sources')} bodyClass="p-0">
				<DataTable
					columns={sourceColumns}
					rows={sources}
					rowKey={(entry) => entry.state.source}
					emptyTitle={t('page.rag.emptySources')}
					virtualize={false}
				/>
			</Card>

			<div class="grid gap-4 lg:grid-cols-2">
				<Card title={t('page.rag.preview')}>
					<div class="space-y-3">
						<Input label={t('page.rag.query')} bind:value={query} size="sm" />
						<div class="grid grid-cols-2 gap-2">
							<Input label={t('page.rag.topK')} bind:value={topK} size="sm" />
							<Input label={t('page.rag.excerptChars')} bind:value={excerptChars} size="sm" />
						</div>
						<div class="flex gap-2">
							<Button
								size="sm"
								disabled={previewBusy || diagnoseBusy}
								onclick={() => void preview()}
							>
								{previewBusy ? t('page.rag.busy') : t('page.rag.previewAction')}
							</Button>
							<Button
								variant="outline"
								size="sm"
								disabled={previewBusy || diagnoseBusy}
								onclick={() => void diagnose()}
							>
								{diagnoseBusy ? t('page.rag.busy') : t('page.rag.diagnoseAction')}
							</Button>
						</div>
						{#if previewed && hits.length === 0}
							<p class="text-caption text-muted-foreground">{t('page.rag.noHits')}</p>
						{/if}
						<ul class="space-y-2">
							{#each hits as hit (hit.chunk_id)}
								<li class="rounded-md border border-border px-2 py-1.5 text-caption">
									<div class="flex items-center justify-between gap-2 font-mono text-micro">
										<span>{hit.chunk_id}</span>
										<span class="tabular-nums">{hit.score.toFixed(3)}</span>
									</div>
									<p class="mt-1 break-words text-foreground">{hit.excerpt}</p>
									<p class="mt-0.5 truncate font-mono text-micro text-muted-foreground">
										{hit.source}
									</p>
								</li>
							{/each}
						</ul>
					</div>
				</Card>

				<Card title={t('page.rag.diagnose')}>
					{#if causes.length === 0}
						<p class="text-caption text-muted-foreground">{t('page.rag.likelyCauses')}</p>
					{:else}
						<ul class="list-disc space-y-1 pl-4 text-caption">
							{#each causes as cause, index (index)}
								<li>{cause}</li>
							{/each}
						</ul>
					{/if}
				</Card>
			</div>
		</div>
	</PageState>
</PageShell>

{#snippet sourceStatusCell(entry: RagSourceStatusEntry)}
	<span class={entry.state.status === 'failed' ? 'text-destructive' : ''}>
		{entry.state.status}
	</span>
	{#if entry.state.error}
		<span class="block text-destructive">{entry.state.error}</span>
	{/if}
{/snippet}

{#snippet sourceActionsCell(entry: RagSourceStatusEntry)}
	<div class="flex items-center gap-1">
		<Button
			variant="ghost"
			size="sm"
			disabled={busy}
			onclick={() => void runAction(() => reindex(entry))}
		>
			{t('page.rag.reindex')}
		</Button>
		<ConfirmButton
			variant="ghost"
			confirmVariant="destructive"
			label={t('page.rag.delete')}
			confirmLabel={t('page.rag.deleteConfirm')}
			cancelLabel={t('common.cancel')}
			disabled={busy}
			onconfirm={() => void runAction(() => remove(entry))}
		/>
	</div>
{/snippet}
