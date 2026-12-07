<script lang="ts">
	import type { Execution, ExecutionKind } from '#lib/types/models';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Progress from '#lib/ui/components/Progress.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import { statusTone } from '#lib/ui/status';
	import { formatDuration, formatRelativeTime, shortId } from '#lib/utils/format';
	import { isErrorStatus } from '#lib/ui/status';
	import { toasts } from '#lib/stores/toast.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';
	import { describeRerunUnsupported, isRerunnableExecutionType } from '#lib/services/executions';

	interface Props {
		execution: Execution;
		selected?: boolean;
		class?: string;
		onselect?: (execution: Execution) => void;
		onopen?: (execution: Execution) => void;
		onrerun?: (execution: Execution) => void;
		rerunning?: boolean;
	}

	let {
		execution,
		selected = false,
		class: className = '',
		onselect,
		onopen,
		onrerun,
		rerunning = false,
	}: Props = $props();

	const KIND_ICON: Record<ExecutionKind, IconName> = {
		workflow: 'workflow',
		agent: 'cpu',
		chat: 'sparkles',
	};

	const tone = $derived(statusTone(execution.status));
	const progressTone = $derived(
		tone === 'danger'
			? 'danger'
			: tone === 'success'
				? 'success'
				: tone === 'running'
					? 'running'
					: 'default',
	);
	const canRerun = $derived(isRerunnableExecutionType(execution.kind));
	const rerunDisabledReason = $derived(
		execution.kind && !canRerun ? describeRerunUnsupported(execution.kind) : '',
	);
	const rowError = $derived(isErrorStatus(execution.status));

	async function copyId(): Promise<void> {
		try {
			await navigator.clipboard.writeText(execution.id);
			toasts.success(t('common.copied'), shortId(execution.id, 12));
		} catch {
			toasts.error(t('domain.graph.copyFailed'), t('domain.graph.copyFailedDetail'));
		}
	}
</script>

<div
	data-execution-id={execution.id}
	class={cn(
		'group rounded-lg border px-3 py-2.5 transition-colors duration-150',
		selected
			? 'border-ring bg-[hsl(var(--state-selected))]'
			: rowError
				? 'border-destructive/40 bg-destructive/[0.04] hover:border-destructive/60 hover:bg-destructive/[0.07]'
				: 'border-border bg-card hover:border-[hsl(var(--border-strong))] hover:bg-[hsl(var(--state-hover))]',
		className,
	)}
>
	<button
		type="button"
		onclick={() => onselect?.(execution)}
		class="w-full text-left"
		aria-pressed={selected}
	>
		<div class="flex items-center justify-between gap-2">
			<span class="min-w-0 flex-1 truncate text-body font-medium text-foreground"
				>{execution.workflowName}</span
			>
			<span class="flex shrink-0 items-center gap-1.5">
				{#if execution.kind}
					<span class="shrink-0" title={execution.kind} aria-label={execution.kind}>
						<Icon name={KIND_ICON[execution.kind]} size={12} class="text-muted-foreground" />
					</span>
				{/if}
				<StatusBadge status={execution.status} size="sm" label={false} />
			</span>
		</div>

		<div class="mt-1 flex flex-wrap items-center gap-2 text-micro text-muted-foreground">
			<span class="font-mono">{shortId(execution.id, 12)}</span>
			<span aria-hidden="true">·</span>
			<span>{formatRelativeTime(execution.startedAt)}</span>
			{#if execution.durationMs !== null}
				<span aria-hidden="true">·</span>
				<span class="tabular-nums">{formatDuration(execution.durationMs)}</span>
			{/if}
			{#if execution.version}
				<span
					class="rounded border border-border px-1 font-mono"
					title={t('domain.executionCard.pinnedVersion')}
				>
					v{execution.version}
				</span>
			{/if}
			{#if execution.parentExecutionId}
				<a
					href={resolve('/executions/[id]', { id: execution.parentExecutionId })}
					class="font-mono underline-offset-2 hover:underline"
					title={t('domain.executionCard.childOfTitle', { id: execution.parentExecutionId })}
					onclick={(event) => event.stopPropagation()}
				>
					{t('domain.executionCard.childOfLabel', { id: shortId(execution.parentExecutionId, 8) })}
				</a>
			{/if}
			{#if execution.rerunOf}
				<a
					href={resolve('/executions/[id]', { id: execution.rerunOf })}
					class="font-mono underline-offset-2 hover:underline"
					title={t('domain.executionCard.rerunOfTitle', { id: execution.rerunOf })}
					onclick={(event) => event.stopPropagation()}
				>
					{t('domain.executionCard.rerunOfLabel', { id: shortId(execution.rerunOf, 8) })}
				</a>
			{/if}
			{#if execution.debug}
				<span class="font-mono" title={t('domain.executionCard.debugTitle')}
					>{t('domain.executionCard.debugLabel')}</span
				>
			{/if}
		</div>

		<div class="mt-2">
			<Progress value={execution.progress} tone={progressTone} />
		</div>

		<div class="mt-1.5 flex items-center justify-between gap-2 text-micro text-muted-foreground">
			<span class="tabular-nums">
				{t('domain.executionCard.tasks', {
					done: execution.tasksDone,
					total: execution.tasksTotal,
				})}
			</span>
			<span class="flex min-w-0 items-center gap-1.5">
				{#if execution.failedNodes > 0}
					<span class="flex items-center gap-1 text-destructive">
						<Icon name="alert-triangle" size={11} />
						{t('domain.executionCard.failed', { count: execution.failedNodes })}
					</span>
				{/if}
				{#if execution.currentNode}
					<span class="truncate font-mono">{execution.currentNode}</span>
				{/if}
			</span>
		</div>
	</button>

	<div
		class="mt-2 flex items-center gap-1 border-t border-border pt-2 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100"
	>
		{#if onopen}
			<IconButton
				icon="arrow-right"
				label={t('page.executions.openDetail')}
				compact
				onclick={() => onopen?.(execution)}
			/>
		{/if}
		{#if onrerun}
			{#if canRerun}
				<IconButton
					icon="refresh"
					label={t('domain.runs.rerun')}
					compact
					disabled={rerunning}
					onclick={() => onrerun?.(execution)}
				/>
			{:else}
				<IconButton
					icon="refresh"
					label={rerunDisabledReason || t('domain.runs.rerun')}
					compact
					disabled={true}
					title={rerunDisabledReason}
					onclick={() => {}}
				/>
			{/if}
		{/if}
		<IconButton icon="copy" label={t('common.copy')} compact onclick={() => void copyId()} />
	</div>
</div>
