<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import { ROW_ITEM_BUTTON, ROW_LIST } from '#lib/ui/components/variants';
	import { cn } from '#lib/ui/cn';
	import PageState from '#lib/components/layout/PageState.svelte';
	import MetricGrid from '#lib/components/domain/MetricGrid.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import { loadDashboardStats, type DashboardStats } from '#lib/services/dashboard';
	import { t } from '#lib/i18n';

	let stats = $state<DashboardStats | null>(null);
	let error = $state<string | null>(null);

	$effect(() => {
		let cancelled = false;
		void loadDashboardStats()
			.then((data) => {
				if (!cancelled) {
					stats = data;
					error = null;
				}
			})
			.catch((err: unknown) => {
				if (!cancelled) {
					error = err instanceof Error ? err.message : String(err);
				}
			});
		return () => {
			cancelled = true;
		};
	});
</script>

<PageShell title={t('page.dashboard.title')}>
	<PageState
		loading={!stats && !error}
		{error}
		errorTitle={t('page.dashboard.loadFailed')}
		skeleton="metrics"
	>
		{#if stats}
			<MetricGrid metrics={stats.metrics} />

			<section class="mt-6">
				<div class="flex items-center justify-between">
					<h2 class="text-heading font-semibold">
						{t('page.dashboard.recentExecutions')}
					</h2>
					<Button variant="link" size="sm" href="/executions">
						{t('page.dashboard.viewAll')}
					</Button>
				</div>
				{#if stats.recentExecutions.length === 0}
					<EmptyState
						title={t('page.dashboard.noExecutions')}
						description={t('page.dashboard.noExecutionsDesc')}
						class="mt-2 surface"
					/>
				{:else}
					<ul class={cn(ROW_LIST, 'mt-2 surface')}>
						{#each stats.recentExecutions as execution (execution.id)}
							<li>
								<button
									type="button"
									class={ROW_ITEM_BUTTON}
									onclick={() => goto(resolve('/executions/[id]', { id: execution.id }))}
								>
									<Icon name="activity" size={15} class="shrink-0 text-muted-foreground" />
									<span class="min-w-0 flex-1 truncate text-body">
										{execution.workflowName || execution.workflowId || execution.id}
									</span>
									<StatusBadge status={execution.status} />
									<span class="hidden shrink-0 text-micro text-muted-foreground sm:block">
										{execution.id.slice(0, 8)}
									</span>
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			</section>
		{/if}
	</PageState>
</PageShell>
