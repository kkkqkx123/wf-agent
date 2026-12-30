<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import { listExecutionTriggers } from '#lib/services/triggers';
	import type { TriggerRecord } from '#lib/types/models';
	import { formatDateTime, formatDuration } from '#lib/utils/format';
	import { t } from '#lib/i18n';

	interface Props {
		executionId: string;
	}

	let { executionId }: Props = $props();

	let records = $state<TriggerRecord[]>([]);
	let seen = $state('');

	// Trigger records are execution scoped. The block is supplementary, so a
	// failed read leaves the overview unchanged instead of raising an error.
	async function load(id: string): Promise<void> {
		try {
			const page = await listExecutionTriggers(id);
			records = page.items;
		} catch {
			records = [];
		}
	}

	$effect(() => {
		const id = executionId;
		if (!id || seen === id) return;
		seen = id;
		void load(id);
	});
</script>

{#if records.length > 0}
	<Card title={t('domain.triggerOrigin.title')}>
		<ul class="space-y-3">
			{#each records as record (record.id)}
				<li class="border-b border-border/60 pb-3 last:border-0 last:pb-0">
					<div class="flex flex-wrap items-center gap-2">
						<span class="font-mono text-caption text-foreground">
							{record.triggerName}{record.templateVersion ? `@${record.templateVersion}` : ''}
						</span>
						{#if record.producerSource}
							<span class="text-micro text-muted-foreground">{record.producerSource}</span>
						{/if}
						{#if record.actionType}
							<span class="font-mono text-micro text-muted-foreground">{record.actionType}</span>
						{/if}
						<StatusBadge status={record.outcome} size="sm" />
						<span class="ml-auto text-micro tabular-nums text-muted-foreground">
							{record.executionTimeMs > 0 ? formatDuration(record.executionTimeMs) : '—'}
						</span>
					</div>
					<p class="mt-1 text-micro text-muted-foreground">
						{record.event || '—'}
						<span class="px-1">·</span>
						{formatDateTime(record.triggeredAt)}
					</p>
					{#if record.error}
						<p class="mt-1 text-micro text-destructive">{record.error}</p>
					{/if}
				</li>
			{/each}
		</ul>
	</Card>
{/if}
