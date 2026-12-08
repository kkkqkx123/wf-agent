<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { cn } from '#lib/ui/cn';
	import { formatNumber } from '#lib/utils/format';
	import { t } from '#lib/i18n';
	import type { CompactionMeta } from '#lib/types/models';

	interface Props {
		meta: CompactionMeta;
		class?: string;
	}

	let { meta, class: className = '' }: Props = $props();

	let expanded = $state(false);

	const hiddenCount = $derived(meta.hiddenMessageCount ?? 0);
	const hasBudget = $derived(
		meta.contextTokens !== null &&
			meta.contextTokens !== undefined &&
			meta.contextBudget !== null &&
			meta.contextBudget !== undefined,
	);
	const hasDetail = $derived(Boolean(meta.isSummaryAnchor) || hasBudget);
</script>

<div class={cn('rounded-lg border border-dashed border-border bg-muted/30 px-3 py-2', className)}>
	<button
		type="button"
		onclick={() => (expanded = !expanded)}
		aria-expanded={expanded}
		title={expanded ? t('chat.compaction.hide') : t('chat.compaction.show')}
		class="flex w-full items-center gap-2 text-left text-micro text-muted-foreground transition-colors hover:text-foreground"
	>
		<Icon name="layers" size={13} />
		<span class="font-medium">{t('chat.compaction.title')}</span>
		{#if hiddenCount > 0}
			<span>· {t('chat.compaction.hidden', { count: formatNumber(hiddenCount) })}</span>
		{/if}
		{#if hasDetail}
			<Icon
				name="chevron-down"
				size={12}
				class={cn('ml-auto shrink-0 transition-transform duration-150', expanded && 'rotate-180')}
			/>
		{/if}
	</button>
	{#if expanded && hasDetail}
		<div
			class="mt-1.5 flex flex-col gap-1 border-t border-border/60 pt-1.5 text-micro text-muted-foreground"
		>
			{#if meta.isSummaryAnchor}
				<p>{t('chat.compaction.anchor')}</p>
			{/if}
			{#if hasBudget}
				<p class="tabular-nums">
					{t('chat.compaction.budget', {
						used: formatNumber(meta.contextTokens ?? 0),
						limit: formatNumber(meta.contextBudget ?? 0),
					})}
				</p>
			{/if}
		</div>
	{/if}
</div>
