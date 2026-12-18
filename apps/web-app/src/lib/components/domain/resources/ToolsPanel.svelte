<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import { LIST_GRID } from '#lib/ui/components/variants';
	import Button from '#lib/ui/components/Button.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import type { Tool } from '#lib/types/models';
	import { t } from '#lib/i18n';
	import { formatNumber, formatPercent } from '#lib/utils/format';

	interface Props {
		tools: Tool[];
		toolEnabled: Record<string, boolean>;
		ontoggle: (id: string, checked: boolean) => void;
		onrun: (tool: Tool) => void;
	}

	let { tools, toolEnabled, ontoggle, onrun }: Props = $props();
</script>

{#if tools.length === 0}
	<EmptyState
		icon="blocks"
		title={t('page.resources.tools.noTools')}
		description={t('page.resources.tools.noToolsDesc')}
		class="surface"
	/>
{:else}
	<div class={LIST_GRID}>
		{#each tools as tool (tool.id)}
			<Card title={tool.name}>
				{#snippet actions()}
					<Switch
						checked={toolEnabled[tool.id] ?? false}
						label={t('page.resources.tools.enable', { name: tool.name })}
						hideLabel
						onchange={(checked) => ontoggle(tool.id, checked)}
					/>
				{/snippet}
				<p class="text-caption text-muted-foreground">
					{tool.description}
				</p>
				<div class="mt-2 flex items-center justify-between text-micro text-muted-foreground">
					<Chip>{tool.kind}</Chip>
					<span class="tabular-nums">
						{t('page.resources.tools.callsOk', {
							calls: formatNumber(tool.calls),
							rate: tool.successRate === null ? '—' : formatPercent(tool.successRate, 0),
						})}
					</span>
				</div>
				{#snippet footer()}
					<div class="flex items-center gap-2">
						<Button variant="ghost" size="sm" onclick={() => onrun(tool)}
							>{t('page.resources.tools.validateRun')}</Button
						>
					</div>
				{/snippet}
			</Card>
		{/each}
	</div>
{/if}
