<script lang="ts">
	import { toneText } from '#lib/ui/components/variants';
	import type { Metric } from '#lib/types/models';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		metrics: Metric[];
		class?: string;
	}

	let { metrics, class: className = '' }: Props = $props();

	// A metric value without an explicit tone keeps full foreground strength.
	const NEUTRAL_TEXT = 'text-foreground';
</script>

<div
	class={cn('grid gap-2', className)}
	style:grid-template-columns="repeat(auto-fit, minmax(min(100%, 9rem), 1fr))"
>
	{#each metrics as metric (metric.labelKey ?? metric.label)}
		<div class="surface px-3 py-2.5">
			<p class="text-micro uppercase tracking-wide text-muted-foreground">
				{metric.labelKey ? t(metric.labelKey) : metric.label}
			</p>
			<p
				class={cn(
					'mt-1 text-heading font-semibold tabular-nums',
					toneText(metric.tone, NEUTRAL_TEXT),
				)}
			>
				{metric.value}
			</p>
			{#if metric.delta}
				<p class="mt-0.5 truncate text-micro text-muted-foreground">
					{metric.delta}
				</p>
			{/if}
		</div>
	{/each}
</div>
