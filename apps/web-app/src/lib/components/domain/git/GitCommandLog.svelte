<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import TuiPanel from '#lib/ui/components/TuiPanel.svelte';
	import { git as gitStore } from '#lib/stores/git.svelte';
	import { t } from '#lib/i18n';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();

	let entries = $derived([...workbench.actionLog].reverse());

	let collapsed = $state(false);
</script>

<TuiPanel
	title={t('domain.git.commandLogTitle')}
	count={workbench.actionLog.length}
	collapsible
	{collapsed}
	onToggle={() => (collapsed = !collapsed)}
>
	{#snippet actions()}
		<Button
			size="sm"
			variant="ghost"
			disabled={gitStore.busy}
			title={t('domain.git.actionUndo')}
			onclick={() => void workbench.runActionId('undo')}
		>
			{t('domain.git.actionUndo')}
		</Button>
		<Button
			size="sm"
			variant="ghost"
			disabled={gitStore.busy}
			title={t('domain.git.actionRedo')}
			onclick={() => void workbench.runActionId('redo')}
		>
			{t('domain.git.actionRedo')}
		</Button>
	{/snippet}
	<ul class="max-h-[24vh] space-y-0.5 overflow-y-auto">
		{#each entries as entry (entry.seq)}
			<li
				class="flex items-baseline gap-1.5 px-1 py-0.5 font-mono text-micro hover:bg-[hsl(var(--state-hover))]"
			>
				<span class="shrink-0 font-semibold text-foreground">{entry.action}</span>
				{#if entry.summary}
					<span class="min-w-0 flex-1 truncate text-muted-foreground">{entry.summary}</span>
				{/if}
				<span class="min-w-0 flex-1 truncate text-right text-muted-foreground">{entry.result}</span>
			</li>
		{/each}
	</ul>
</TuiPanel>
