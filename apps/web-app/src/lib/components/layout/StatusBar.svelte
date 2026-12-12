<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { navItemFor } from '#lib/config/navigation';
	import {
		onDirectoryChange,
		onWorkspaceLabelChange,
		resolveDirectory,
		resolveTabLabel,
	} from '#lib/api/workspace';
	import { health } from '#lib/stores/health.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	const activeItem = $derived(navItemFor(page.url.pathname));

	let workspaceLabel = $state('');
	let workspaceDir = $state<string | undefined>(undefined);

	function refreshWorkspace(): void {
		workspaceDir = resolveDirectory();
		workspaceLabel = resolveTabLabel();
	}

	onMount(() => {
		health.start();
		refreshWorkspace();
		const offDirectory = onDirectoryChange(refreshWorkspace);
		const offLabel = onWorkspaceLabelChange(refreshWorkspace);
		return () => {
			offDirectory();
			offLabel();
		};
	});

	const statusLabel = $derived(
		health.status === 'online'
			? t('layout.statusBar.apiOnline')
			: health.status === 'offline'
				? t('layout.statusBar.apiOffline')
				: t('layout.statusBar.apiChecking'),
	);

	const dotClass = $derived(
		health.status === 'online'
			? 'bg-success'
			: health.status === 'offline'
				? 'bg-destructive'
				: 'bg-warning animate-pulse-dot',
	);
</script>

<footer
	class="status-bar page-content flex shrink-0 cursor-default items-center gap-3 border-t border-border bg-card text-micro text-muted-foreground select-none"
	aria-label={t('layout.statusBar.connection')}
>
	<span class="flex shrink-0 items-center gap-1.5" title={statusLabel}>
		<span class={cn('h-1.5 w-1.5 rounded-full', dotClass)}></span>
		<span>{statusLabel}</span>
	</span>

	<span class="h-3 w-px shrink-0 bg-border" aria-hidden="true"></span>

	<span class="flex min-w-0 items-center gap-1.5">
		<Icon name="folder" size={11} class="shrink-0" />
		<span class="truncate" title={workspaceDir ?? workspaceLabel}>
			{workspaceLabel || t('layout.topbar.noWorkspace')}
		</span>
	</span>

	<span class="ml-auto flex min-w-0 items-center gap-3">
		{#if activeItem}
			<span class="truncate">{activeItem.label()}</span>
		{/if}
		<span class="hidden shrink-0 items-center gap-1 sm:flex">
			<Icon name="command" size={11} />
			<span>{t('layout.statusBar.commandHint')}</span>
		</span>
	</span>
</footer>
