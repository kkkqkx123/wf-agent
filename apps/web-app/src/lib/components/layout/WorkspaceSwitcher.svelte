<script lang="ts">
	import { onMount } from 'svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Tooltip from '#lib/ui/components/Tooltip.svelte';
	import FloatingPanel from '#lib/ui/components/FloatingPanel.svelte';
	import { t } from '#lib/i18n';
	import { cn } from '#lib/ui/cn';
	import {
		addBackgroundConnection,
		fetchServerDirectories,
		onConnectionsChange,
		onDirectoryChange,
		onWorkspaceLabelChange,
		pinnedDirectory,
		readBackgroundConnections,
		readRecentDirectories,
		removeBackgroundConnection,
		resolveDirectory,
		resolveTabLabel,
		setDirectory,
		shortWorkspaceName,
		type RecentDirectory,
	} from '#lib/api/client';

	interface Props {
		/** Rail mode renders an icon-only trigger for the collapsed sidebar. */
		compact?: boolean;
		class?: string;
	}

	let { compact = false, class: className = '' }: Props = $props();

	let root: HTMLDivElement | undefined = $state();
	let open = $state(false);
	let directory = $state<string | undefined>(undefined);
	let label = $state('');
	let dirInput = $state('');
	let dirError = $state<string | null>(null);
	let dirSaving = $state(false);
	let allowedRoots = $state<string[] | null>(null);
	let dirKnown = $state(false);
	let cached = $state<Array<{ directory: string; project: string }>>([]);
	let recentDirs = $state<RecentDirectory[]>([]);
	let backgroundDirs = $state<string[]>([]);
	let pinned = $state<string | undefined>(undefined);

	const shortName = $derived(shortWorkspaceName(directory));
	const triggerTitle = $derived(directory ?? label);

	function refresh(): void {
		directory = resolveDirectory();
		label = resolveTabLabel();
		if (!open) dirInput = directory ?? '';
		recentDirs = readRecentDirectories();
		backgroundDirs = readBackgroundConnections();
	}

	async function loadServerState(): Promise<void> {
		const state = await fetchServerDirectories();
		if (!state) return;
		dirKnown = true;
		allowedRoots = state.allowedRoots;
		cached = state.cached.map((entry) => ({
			directory: entry.directory,
			project: entry.project,
		}));
	}

	function toggle(): void {
		if (open) {
			open = false;
			return;
		}
		dirError = null;
		dirInput = directory ?? '';
		recentDirs = readRecentDirectories();
		open = true;
	}

	function pinBackground(dir: string): void {
		dirError = null;
		try {
			backgroundDirs = addBackgroundConnection(dir);
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		}
	}

	function unpinBackground(dir: string): void {
		backgroundDirs = removeBackgroundConnection(dir);
	}

	function applySwitch(next: string | undefined): void {
		dirError = null;
		dirSaving = true;
		try {
			setDirectory(next?.trim() ? next : undefined);
			refresh();
			open = false;
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		} finally {
			dirSaving = false;
		}
	}

	function onInputKeydown(event: KeyboardEvent): void {
		if (event.key === 'Enter') {
			event.preventDefault();
			applySwitch(dirInput);
		} else if (event.key === 'Escape') {
			event.preventDefault();
			open = false;
		}
	}

	onMount(() => {
		pinned = pinnedDirectory();
		refresh();
		void loadServerState();
		const offDirectory = onDirectoryChange(() => refresh());
		const offLabel = onWorkspaceLabelChange(() => refresh());
		const offConnections = onConnectionsChange(() => refresh());
		return () => {
			offDirectory();
			offLabel();
			offConnections();
		};
	});
</script>

<div bind:this={root} class={cn(compact ? 'flex justify-center' : 'w-full', className)}>
	{#if compact}
		<Tooltip text={triggerTitle || t('layout.sidebar.switchWorkspace')} side="right" class="w-full">
			<IconButton
				icon="folder"
				label={t('layout.sidebar.switchWorkspace')}
				active={open}
				onclick={toggle}
			/>
		</Tooltip>
	{:else}
		<button
			type="button"
			onclick={toggle}
			aria-haspopup="dialog"
			aria-expanded={open}
			title={triggerTitle || t('layout.sidebar.switchWorkspace')}
			class={cn(
				'flex w-full items-center gap-2 rounded-md border px-2 py-1.5 text-left select-none transition-colors',
				open
					? 'border-primary/40 bg-[hsl(var(--state-selected))]'
					: 'border-border bg-card/40 hover:bg-[hsl(var(--state-hover))]',
			)}
		>
			<span
				class="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground"
			>
				<Icon name="folder" size={14} />
			</span>
			<span class="min-w-0 flex-1">
				<span class="block text-micro uppercase tracking-wide text-muted-foreground">
					{t('layout.sidebar.workspace')}
				</span>
				<span class="block truncate text-body text-foreground">
					{shortName || label || t('layout.sidebar.noWorkspace')}
				</span>
			</span>
			<Icon name="chevron-down" size={14} class="shrink-0 text-muted-foreground" />
		</button>
	{/if}

	<FloatingPanel
		anchor={root ?? null}
		{open}
		side="bottom"
		align="start"
		width="20rem"
		role="dialog"
		ariaLabel={t('layout.sidebar.switchWorkspace')}
		onClose={() => (open = false)}
	>
		<div class="space-y-3 p-3">
			<div class="flex items-center justify-between gap-2">
				<p class="text-body font-medium text-foreground">{t('layout.sidebar.switchWorkspace')}</p>
				<IconButton icon="x" label={t('common.close')} compact onclick={() => (open = false)} />
			</div>

			{#if pinned}
				<p class="rounded-md border border-warning/40 bg-warning/10 p-2 text-caption text-warning">
					{t('layout.sidebar.pinnedWorkspace')}
				</p>
				<p class="truncate font-mono text-caption text-foreground select-text" title={pinned}>{pinned}</p>
			{:else}
				<Input
					bind:value={dirInput}
					placeholder={t('layout.sidebar.workspacePlaceholder')}
					aria-label={t('layout.sidebar.switchWorkspace')}
					class="font-mono"
					onkeydown={onInputKeydown}
				/>
				{#if dirError}
					<p class="text-caption text-destructive select-text">{dirError}</p>
				{/if}
				<p class="text-caption text-muted-foreground select-text">
					{#if dirKnown}
						{#if allowedRoots !== null && allowedRoots.length > 0}
							{t('layout.sidebar.allowedRoots', { roots: allowedRoots.join(', ') })}
						{:else}
							{t('layout.sidebar.allowAny')}
						{/if}
					{:else}
						{t('layout.sidebar.directoriesUnavailable')}
					{/if}
				</p>
				<div class="flex gap-2">
					<Button size="sm" disabled={dirSaving} onclick={() => applySwitch(dirInput)}>
						{t('layout.sidebar.switchAction')}
					</Button>
					<Button size="sm" variant="outline" onclick={() => applySwitch(undefined)}>
						{t('layout.sidebar.clearWorkspace')}
					</Button>
				</div>
			{/if}

			{#if pinned === undefined && backgroundDirs.length > 0}
				<div>
					<p class="px-1 pb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('layout.sidebar.backgroundConnections')}
					</p>
					<div class="max-h-36 space-y-1 overflow-y-auto">
						{#each backgroundDirs as background (background)}
							<div
								class="flex items-center gap-1 rounded-md border border-border bg-muted/30 px-1 py-0.5"
							>
								<button
									type="button"
									onclick={() => applySwitch(background)}
									title={background}
									class="flex min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 py-1 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
								>
									<Icon name="layers" size={13} class="shrink-0 text-muted-foreground" />
									<span class="min-w-0 flex-1">
										<span class="block truncate text-body text-foreground">
											{shortWorkspaceName(background) || background}
										</span>
										<span class="block truncate font-mono text-micro text-muted-foreground">
											{background}
										</span>
									</span>
								</button>
								<IconButton
									icon="arrow-right"
									label={t('layout.sidebar.switchToMain')}
									compact
									onclick={() => applySwitch(background)}
								/>
								<IconButton
									icon="x"
									label={t('layout.sidebar.unpinBackground')}
									compact
									onclick={() => unpinBackground(background)}
								/>
							</div>
						{/each}
					</div>
				</div>
			{/if}

			{#if cached.length > 0}
				<div>
					<p class="px-1 pb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('layout.sidebar.knownWorkspaces')}
					</p>
					<div class="max-h-36 space-y-1 overflow-y-auto">
						{#each cached as entry (entry.directory)}
							<div class="flex items-center gap-1">
								<button
									type="button"
									disabled={pinned !== undefined}
									onclick={() => applySwitch(entry.directory)}
									title={entry.directory}
									class="flex min-w-0 flex-1 items-center gap-2 rounded-md border border-border bg-muted/30 px-2 py-1.5 text-left transition-colors hover:bg-[hsl(var(--state-hover))] disabled:cursor-not-allowed disabled:opacity-60"
								>
									<Icon name="folder" size={13} class="shrink-0 text-muted-foreground" />
									<span class="min-w-0 flex-1">
										<span class="block truncate text-body text-foreground">
											{shortWorkspaceName(entry.directory) || entry.directory}
										</span>
										<span class="block truncate font-mono text-micro text-muted-foreground">
											{entry.directory}
										</span>
									</span>
									{#if entry.directory === directory}
										<Icon name="check" size={13} class="shrink-0 text-success" />
									{/if}
								</button>
								{#if pinned === undefined && entry.directory !== directory && !backgroundDirs.includes(entry.directory)}
									<IconButton
										icon="plus"
										label={t('layout.sidebar.pinBackground')}
										compact
										onclick={() => pinBackground(entry.directory)}
									/>
								{/if}
							</div>
						{/each}
					</div>
				</div>
			{/if}

			{#if recentDirs.length > 0}
				<div>
					<p class="px-1 pb-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('layout.sidebar.recentWorkspaces')}
					</p>
					<div class="max-h-36 space-y-1 overflow-y-auto">
						{#each recentDirs.slice(0, 6) as entry (entry.directory)}
							<div class="flex items-center gap-1">
								<button
									type="button"
									disabled={pinned !== undefined}
									onclick={() => applySwitch(entry.directory)}
									title={entry.directory}
									class="flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 py-1.5 text-left text-body transition-colors hover:bg-[hsl(var(--state-hover))] disabled:cursor-not-allowed disabled:opacity-60"
								>
									<Icon name="history" size={13} class="shrink-0 text-muted-foreground" />
									<span class="min-w-0 flex-1 truncate font-mono text-foreground">
										{entry.directory}
									</span>
									{#if entry.directory === directory}
										<Icon name="check" size={13} class="shrink-0 text-success" />
									{/if}
								</button>
								{#if pinned === undefined && entry.directory !== directory && !backgroundDirs.includes(entry.directory)}
									<IconButton
										icon="plus"
										label={t('layout.sidebar.pinBackground')}
										compact
										onclick={() => pinBackground(entry.directory)}
									/>
								{/if}
							</div>
						{/each}
					</div>
				</div>
			{/if}
		</div>
	</FloatingPanel>
</div>
