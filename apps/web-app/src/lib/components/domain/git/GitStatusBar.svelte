<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { t } from '#lib/i18n';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();
</script>

<div
	class="flex flex-wrap items-center gap-x-3 gap-y-1 border border-border bg-card px-2 py-1 font-mono text-micro select-none"
	role="status"
	aria-label={t('domain.git.keyHints')}
>
	<span class="font-semibold tracking-wider text-info uppercase">[{workbench.panel}]</span>
	{#if workbench.pendingJump}
		<span class="rounded bg-info/15 px-1 font-semibold text-info" role="status">g…</span>
	{/if}
	{#if workbench.registryDrift}
		{@const drift = workbench.registryDrift}
		{@const parts = [
			drift.unknown.length > 0
				? `${t('domain.git.bindingsDrifted')}: ${drift.unknown.slice(0, 3).join(', ')}`
				: '',
			drift.missing.length > 0
				? `${t('domain.git.bindingsIncomplete')}: ${drift.missing.slice(0, 3).join(', ')}`
				: '',
		].filter(Boolean)}
		<span
			class="rounded bg-warning/15 px-1 font-semibold text-warning"
			role="status"
			title={parts.join(' · ')}
		>
			{t('domain.git.bindingsDrifted')}
		</span>
	{/if}
	{#if workbench.selection}
		<span class="max-w-64 truncate text-muted-foreground">{workbench.selection}</span>
	{/if}
	{#if workbench.rebaseBase}
		<span class="rounded bg-warning/15 px-1 text-warning" title={workbench.rebaseBase}>
			{t('domain.git.rebaseBase')}: {workbench.rebaseBase.slice(0, 7)}
		</span>
	{/if}
	{#if workbench.rangeCount > 0}
		<span class="rounded bg-info/15 px-1 text-info">
			{t('domain.git.rangeSelected', { count: workbench.rangeCount })}
		</span>
	{/if}
	<span class="text-muted-foreground"
		>{t('domain.git.controlsCount', { count: workbench.controls.length })}</span
	>
	{#if workbench.progressLatest}
		<span class="max-w-96 truncate text-info" role="status" title={workbench.progressLatest}>
			{workbench.progressLatest}
		</span>
	{/if}
	{#if workbench.refreshing}
		<span
			class="flex items-center gap-1 text-muted-foreground"
			role="status"
			title={t('common.refresh')}
		>
			<Icon name="loader" size="xs" class="animate-spin" />
		</span>
	{/if}
	<span class="ml-auto flex items-center gap-1">
		<Button
			size="sm"
			variant="ghost"
			title={t('domain.git.allActions')}
			onclick={() => {
				workbench.helpOpen = true;
			}}
		>
			<span class="text-muted-foreground">?</span>
			{t('domain.git.helpLabel')}
		</Button>
		<Button
			size="sm"
			variant="ghost"
			title={t('domain.git.focusFilter')}
			onclick={() => workbench.focusFilter()}
		>
			<span class="text-muted-foreground">/</span>
			{t('domain.git.filterLabel')}
		</Button>
		<Button
			size="sm"
			variant="ghost"
			title={t('domain.git.focusKeyInput')}
			onclick={() => workbench.focusKeyInput()}
		>
			<span class="text-muted-foreground">^/</span>
			{t('domain.git.keysLabel')}
		</Button>
	</span>
</div>
