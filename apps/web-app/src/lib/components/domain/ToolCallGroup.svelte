<script lang="ts">
	import type { Snippet } from 'svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import ToolCallCard from '#lib/components/domain/ToolCallCard.svelte';
	import {
		describeToolGroup,
		groupToolNames,
		toolGroupProgress,
		type ToolCallGroup,
	} from '#lib/utils/tool-output';
	import type { ToolCallEntry } from '#lib/types/models';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		group: ToolCallGroup;
		open: boolean;
		ontoggle: () => void;
		/** Member row rendering; defaults to a plain tool card. Call sites
		 * pass their locate-on-graph wrapper here. */
		member?: Snippet<[ToolCallEntry]>;
		class?: string;
	}

	let { group, open, ontoggle, member, class: className = '' }: Props = $props();

	const progress = $derived(toolGroupProgress(group));
	const subtitle = $derived(groupToolNames(group));
	const title = $derived.by(() => {
		if (group.kind === 'read') {
			if (progress.active > 0) {
				return progress.active === 1
					? t('domain.toolCall.groupReadingOne')
					: t('domain.toolCall.groupReadingMany', { count: progress.active });
			}
			return progress.total === 1
				? t('domain.toolCall.groupReadOne')
				: t('domain.toolCall.groupReadMany', { count: progress.total });
		}
		if (group.kind === 'edit') {
			if (progress.active > 0) {
				return progress.active === 1
					? t('domain.toolCall.groupEditingOne')
					: t('domain.toolCall.groupEditingMany', { count: progress.active });
			}
			return progress.total === 1
				? t('domain.toolCall.groupEditOne')
				: t('domain.toolCall.groupEditMany', { count: progress.total });
		}
		return describeToolGroup(group);
	});
</script>

<section class={cn('overflow-hidden surface', className)}>
	<button
		type="button"
		onclick={ontoggle}
		aria-expanded={open}
		class="flex w-full items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
	>
		<Icon
			name={progress.active > 0 ? 'refresh' : group.kind === 'edit' ? 'file' : 'search'}
			size="sm"
			class={cn('shrink-0 text-muted-foreground', progress.active > 0 && 'animate-spin')}
		/>
		<span
			class="min-w-0 flex-1 truncate text-caption text-foreground"
			aria-live={progress.active > 0 ? 'polite' : undefined}
		>
			{title}
			<span class="ml-1 font-mono text-micro text-muted-foreground">
				{subtitle}
			</span>
		</span>
		<Icon
			name="chevron-down"
			size="sm"
			class={cn(
				'shrink-0 text-muted-foreground transition-transform duration-150',
				open && 'rotate-180',
			)}
		/>
	</button>

	{#if open}
		<div class="animate-panel-in space-y-2 border-t border-border px-3 py-2.5">
			{#each group.members as entry (entry.id)}
				{#if member}
					{@render member(entry)}
				{:else}
					<ToolCallCard {entry} />
				{/if}
			{/each}
		</div>
	{/if}
</section>
