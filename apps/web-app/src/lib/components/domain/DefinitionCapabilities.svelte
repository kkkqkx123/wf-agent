<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import DefinitionDraftsPanel from '#lib/components/domain/DefinitionDraftsPanel.svelte';
	import DefinitionVersionsPanel from '#lib/components/domain/DefinitionVersionsPanel.svelte';
	import {
		getDefinitionLifecycle,
		listDefinitionDrafts,
		listDefinitionVersions,
		promoteDefinitionDraft,
		validateDefinitionDraft,
		type DefinitionLifecycle,
	} from '#lib/services/definitions';
	import { getDependencyImpact } from '#lib/services/dependencies';
	import {
		parseDefinitionChange,
		watchDefinitionInvalidation,
	} from '#lib/services/list-invalidation';
	import { getWorkflowGraph } from '#lib/services/workflows';
	import type { DisplayEdge, DisplayNode } from '#lib/graph/display-model';
	import { EditLockStore } from '#lib/stores/edit-lock.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import type {
		DefinitionDraft,
		DefinitionKind,
		DefinitionVersion,
		DependentImpact,
		PromoteReport,
	} from '#lib/types/models';
	import { t } from '#lib/i18n';

	interface Props {
		/** The kind of definition the capabilities belong to. */
		kind: DefinitionKind;
		/** The definition the capabilities apply to. */
		definitionId: string;
	}

	let { kind, definitionId }: Props = $props();

	// The lease is bound to one kind of definition for the lifetime of the
	// panel; the kind never changes under a mounted panel.
	const lock = new EditLockStore(untrack(() => kind));

	let drafts = $state<DefinitionDraft[]>([]);
	let versions = $state<DefinitionVersion[]>([]);
	let lifecycle = $state<DefinitionLifecycle | null>(null);
	let nodes = $state<DisplayNode[]>([]);
	let edges = $state<DisplayEdge[]>([]);
	let impact = $state<PromoteReport | null>(null);
	let impactLoading = $state(false);
	let loading = $state(true);
	let loadError = $state<string | null>(null);

	function impactBadge(level: string): 'success' | 'warning' | 'danger' {
		if (level === 'error') return 'danger';
		if (level === 'warning') return 'warning';
		return 'success';
	}

	function impactDetail(row: DependentImpact): string {
		return [...row.errors, ...row.warnings].join('; ');
	}

	async function loadImpact(): Promise<void> {
		impactLoading = true;
		try {
			impact = await getDependencyImpact(kind, definitionId);
		} catch (e) {
			toasts.error(
				t('domain.definition.impactLoadFailed'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			impactLoading = false;
		}
	}

	/**
	 * Load every capability section. `silent` refreshes behind the existing
	 * content (event-driven invalidation, post-write reconciliation) and
	 * never swaps the panel back to a skeleton; only the initial load and an
	 * explicit retry show the loading state. All independent requests run in
	 * parallel.
	 */
	async function load(options: { silent?: boolean } = {}): Promise<void> {
		const silent = options.silent === true;
		if (!silent) {
			loading = true;
			loadError = null;
		}
		try {
			const graphRequest =
				kind === 'workflow'
					? getWorkflowGraph(definitionId).catch(() => null)
					: Promise.resolve(null);
			const [loadedDrafts, loadedVersions, loadedLifecycle, loadedImpact, graph] =
				await Promise.all([
					listDefinitionDrafts(kind, definitionId),
					listDefinitionVersions(kind, definitionId),
					getDefinitionLifecycle(kind, definitionId).catch(() => null),
					getDependencyImpact(kind, definitionId).catch(() => null),
					graphRequest,
				]);
			drafts = loadedDrafts;
			versions = loadedVersions;
			lifecycle = loadedLifecycle;
			impact = loadedImpact;
			// Only a workflow has a graph to diff; other kinds compare
			// the fields that changed.
			if (graph) {
				// The workflow service speaks graph nodes and edges;
				// the diff view speaks display nodes and edges.
				nodes = graph.nodes.map((node) => ({
					id: node.id,
					label: node.label,
					kind: node.kind,
					status: node.status,
					iteration: node.iteration,
				}));
				edges = graph.edges.map((edge) => ({
					id: edge.id,
					source: edge.from,
					target: edge.to,
					label: edge.label,
					kind: edge.kind,
					taken: edge.taken,
				}));
			} else {
				nodes = [];
				edges = [];
			}
		} catch (e) {
			if (!silent) {
				loadError = e instanceof Error ? e.message : t('domain.definition.loadFailed');
			}
		} finally {
			if (!silent) loading = false;
		}
	}

	async function promote(draftId: string): Promise<void> {
		try {
			const report = await promoteDefinitionDraft(kind, draftId);
			impact = {
				resourceKind: kind,
				resourceId: definitionId,
				dependents: report.dependents,
				errorCount: report.errorCount,
				warningCount: report.warningCount,
				passCount: report.passCount,
			};
			toasts.success(
				t('domain.definition.promoted', {
					passed: report.passCount,
					warnings: report.warningCount,
				}),
			);
			if (report.dependents.length > 0) {
				const message = t('domain.definition.impactSummary', {
					count: report.dependents.length,
					passed: report.passCount,
					warnings: report.warningCount,
					errors: report.errorCount,
				});
				if (report.errorCount > 0) toasts.warning(message);
				else toasts.info(message);
			}
			await load({ silent: true });
		} catch (e) {
			toasts.error(
				t('domain.definition.promoteFailed'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function validate(draftId: string): Promise<void> {
		try {
			const validation = await validateDefinitionDraft(kind, draftId);
			drafts = drafts.map((draft) =>
				draft.id === draftId
					? {
							...draft,
							valid: validation.valid,
							status: validation.status,
							errors: validation.errors,
							warnings: validation.warnings,
							issues: validation.issues,
						}
					: draft,
			);
			if (validation.status === 'unavailable') {
				toasts.error(validation.message ?? t('domain.definition.validateFailed'));
				return;
			}
			toasts.success(
				validation.valid
					? t('domain.definition.validatePassed')
					: t('domain.definition.validateIssues', { count: validation.errors.length }),
			);
		} catch (e) {
			toasts.error(
				t('domain.definition.validateFailed'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	$effect(() => {
		lock.watch(definitionId);
	});

	onDestroy(() => lock.releaseAndDispose());

	onMount(() => {
		void load();
		// Another editor (or an upstream child change) invalidates the
		// cached drafts, versions and impact: refresh them in place. Only
		// events for this definition reload; payloads without metadata
		// reload conservatively so older servers still converge.
		return watchDefinitionInvalidation((events) => {
			const matched = events.some((event) => {
				const change = parseDefinitionChange(event);
				if (change.kind !== null && change.kind !== kind) return false;
				if (change.definitionId !== null && change.definitionId !== definitionId) return false;
				return true;
			});
			if (matched) void load({ silent: true });
		});
	});
</script>

<div class="space-y-3">
	<div class="flex flex-wrap items-center gap-2 text-caption">
		{#if lifecycle === 'draft'}
			<Badge variant="warning">{t('domain.definition.lifecycleDraft')}</Badge>
		{:else if lifecycle === 'expired'}
			<Badge variant="danger">{t('domain.definition.lifecycleExpired')}</Badge>
		{:else if lifecycle === 'formal'}
			<Badge variant="success">{t('domain.definition.lifecycleFormal')}</Badge>
		{/if}
		{#if lock.held}
			<Badge variant="success">{t('domain.workflowEdit.lockHeld')}</Badge>
		{:else if lock.lockedByOther}
			<Badge variant="danger"
				>{t('domain.workflowEdit.lockedByOther', {
					holder: lock.displayHolder,
				})}</Badge
			>
		{:else}
			<Badge variant="outline">{t('domain.workflowEdit.unlocked')}</Badge>
		{/if}
		{#if lock.refreshError}
			<span class="text-micro text-muted-foreground"
				>{t('domain.workflowEdit.lockQueryFailed')}</span
			>
		{/if}
		{#if !lock.held}
			<Button size="sm" onclick={() => void lock.acquire()}>
				{t('domain.definition.acquireLock')}
			</Button>
		{/if}
		{#if lock.held}
			<Button variant="ghost" size="sm" onclick={() => void lock.release()}>
				{t('domain.definition.releaseLock')}
			</Button>
		{/if}
	</div>

	{#if loading}
		<Skeleton lines={4} class="surface p-4" />
	{:else if loadError}
		<ErrorState
			title={t('domain.definition.loadFailed')}
			description={loadError}
			onretry={() => void load()}
			class="surface"
		/>
	{:else}
		<Card title={t('domain.definition.draftsTitle')}>
			<DefinitionDraftsPanel
				{kind}
				{drafts}
				onpromote={(draftId) => void promote(draftId)}
				onvalidate={(draftId) => void validate(draftId)}
			/>
		</Card>

		<DefinitionVersionsPanel
			{kind}
			{definitionId}
			{versions}
			{nodes}
			{edges}
			onchanged={() => void load({ silent: true })}
		/>

		<Card title={t('domain.definition.impactTitle')}>
			<div class="flex flex-wrap items-center gap-2 text-caption">
				<Button
					size="sm"
					variant="outline"
					disabled={impactLoading}
					onclick={() => void loadImpact()}
				>
					{t('domain.definition.refreshImpact')}
				</Button>
				{#if impact && impact.dependents.length > 0}
					<span class="text-muted-foreground">
						{t('domain.definition.impactSummary', {
							count: impact.dependents.length,
							passed: impact.passCount,
							warnings: impact.warningCount,
							errors: impact.errorCount,
						})}
					</span>
				{/if}
			</div>
			{#if impact && impact.errorCount > 0}
				<p class="mt-2 text-caption text-warning">
					{t('domain.definition.impactNeedsAttention')}
				</p>
			{/if}
			{#if impact && impact.dependents.length > 0}
				<div class="mt-3 space-y-2">
					{#each impact.dependents as row (`${row.workflowId}:${row.nodeId}:${row.field}`)}
						<div class="flex flex-wrap items-center gap-2 text-caption">
							<Badge variant={impactBadge(row.level)}>{row.level}</Badge>
							<span>{row.workflowName || row.workflowId}</span>
							<span class="text-micro text-muted-foreground">
								{row.nodeId} · {row.field}
							</span>
							{#if impactDetail(row)}
								<span class="text-micro text-muted-foreground">{impactDetail(row)}</span>
							{/if}
						</div>
					{/each}
				</div>
			{:else if !impactLoading}
				<p class="mt-2 text-caption text-muted-foreground">
					{t('domain.definition.impactEmpty')}
				</p>
			{/if}
		</Card>

		<Card title={t('domain.definition.runsInExecutionDomain')}>
			<p class="text-caption text-muted-foreground">
				{t('domain.definition.runsReadOnlyNote')}
			</p>
			<div class="mt-2">
				<Button
					size="sm"
					variant="outline"
					href={`/executions?definition=${encodeURIComponent(`${kind}:${definitionId}`)}`}
				>
					{t('domain.definition.viewRuns')}
				</Button>
			</div>
		</Card>
	{/if}
</div>
