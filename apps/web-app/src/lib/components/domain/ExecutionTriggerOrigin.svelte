<script lang="ts">
	import { resolve } from '$app/paths';
	import Card from '#lib/ui/components/Card.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import { listExecutionTriggers } from '#lib/services/triggers';
	import type { TriggerRecord } from '#lib/types/models';
	import { formatDateTime, formatDuration, shortId } from '#lib/utils/format';
	import { errorMessage } from '#lib/utils/error';
	import { t } from '#lib/i18n';

	interface Props {
		executionId: string;
	}

	let { executionId }: Props = $props();

	let records = $state<TriggerRecord[]>([]);
	let loadError = $state('');
	let seen = $state('');

	// Trigger records are execution scoped, in both directions: rows this
	// execution emitted and rows whose action created it. The block is
	// supplementary, but a failed read renders its own error row so it
	// stays distinguishable from a run that never fired.
	async function load(id: string): Promise<void> {
		try {
			const page = await listExecutionTriggers(id);
			if (id !== executionId) return;
			records = page.items;
			loadError = '';
		} catch (e) {
			if (id !== executionId) return;
			records = [];
			loadError = errorMessage(e, t('domain.triggerOrigin.loadFailed'));
		}
	}

	function retry(): void {
		seen = '';
		if (executionId) void load(executionId);
	}

	$effect(() => {
		const id = executionId;
		if (!id || seen === id) return;
		seen = id;
		void load(id);
	});

	/** Which side of the fire this execution sits on. */
	function directionOf(record: TriggerRecord): 'created' | 'emitted' | null {
		if (record.childExecutionId !== '' && record.childExecutionId === executionId) {
			return 'created';
		}
		if (record.executionId === executionId || record.agentLoopId === executionId) {
			return 'emitted';
		}
		return null;
	}

	/**
	 * Agent cold-start rows record `completed` when the child loop was
	 * submitted, not when it finished; workflow cold-start rows mean
	 * the run reached its terminal state.
	 */
	function submittedOnly(record: TriggerRecord): boolean {
		return record.actionType === 'execute_agent' && record.outcome === 'completed';
	}
</script>

{#if records.length > 0 || loadError}
	<Card title={t('domain.triggerOrigin.title')}>
		{#if loadError}
			<div class="flex flex-wrap items-center gap-2">
				<p class="text-micro text-destructive">{loadError}</p>
				<Button variant="outline" size="sm" onclick={retry}>
					{t('domain.triggerOrigin.retry')}
				</Button>
			</div>
		{:else}
			<ul class="space-y-3">
				{#each records as record (record.id)}
					{@const direction = directionOf(record)}
					<li class="border-b border-border/60 pb-3 last:border-0 last:pb-0">
						<div class="flex flex-wrap items-center gap-2">
							{#if record.templateId}
								<a
									href={resolve('/templates/[kind]/[id]', {
										kind: 'trigger',
										id: record.templateId,
									})}
									class="font-mono text-caption text-foreground underline-offset-2 hover:underline"
								>
									{record.triggerName}{record.templateVersion
										? `@${record.templateVersion}`
										: ''}
								</a>
							{:else}
								<span class="font-mono text-caption text-foreground">
									{record.triggerName}{record.templateVersion
										? `@${record.templateVersion}`
										: ''}
								</span>
							{/if}
							{#if direction}
								<span class="text-micro text-muted-foreground">
									{t(
										direction === 'created'
											? 'domain.triggerOrigin.createdThisRun'
											: 'domain.triggerOrigin.emittedByThisRun',
									)}
								</span>
							{/if}
							{#if record.producerSource}
								<span class="text-micro text-muted-foreground">{record.producerSource}</span>
							{/if}
							{#if record.actionType}
								<span class="font-mono text-micro text-muted-foreground">{record.actionType}</span>
							{/if}
							<StatusBadge status={record.outcome} size="sm" />
							{#if submittedOnly(record)}
								<span class="text-micro text-muted-foreground">
									{t('domain.triggerOrigin.submitted')}
								</span>
							{/if}
							<span class="ml-auto text-micro tabular-nums text-muted-foreground">
								{record.executionTimeMs > 0 ? formatDuration(record.executionTimeMs) : '—'}
							</span>
						</div>
						<p class="mt-1 text-micro text-muted-foreground">
							{record.event || '—'}
							<span class="px-1">·</span>
							{formatDateTime(record.triggeredAt)}
							{#if direction === 'emitted' && record.childExecutionId}
								<span class="px-1">·</span>
								<a
									href={resolve('/executions/[id]', { id: record.childExecutionId })}
									class="font-mono underline-offset-2 hover:underline"
								>
									{shortId(record.childExecutionId)}
								</a>
							{/if}
						</p>
						{#if record.error}
							<p class="mt-1 text-micro text-destructive">{record.error}</p>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
	</Card>
{/if}
