<script lang="ts">
	import { onMount } from 'svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Slider from '#lib/ui/components/Slider.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import {
		preferences,
		type AutoTitleMode,
		type ChatExecutionPreference,
	} from '#lib/stores/preferences.svelte';
	import { t, message } from '#lib/i18n';
	import {
		fetchServerDirectories,
		onDirectoryChange,
		onWorkspaceLabelChange,
		pinnedDirectory,
		readRecentDirectories,
		resolveDirectory,
		resolveHostPrefix,
		resolveTabLabel,
		resolveTabName,
		setDirectory,
		setHostPrefix,
		setTabName,
		type RecentDirectory,
	} from '#lib/api/client';

	const TITLE_MODE_OPTIONS = [
		{ value: 'off', label: message('page.settings.autoTitleOff') },
		{ value: 'truncate', label: message('page.settings.autoTitleTruncate') },
		{ value: 'llm', label: message('page.settings.autoTitleLlm') },
	];

	const CHAT_EXECUTION_OPTIONS = [
		{ value: 'agent', label: message('page.settings.chatExecutionAgent') },
		{ value: 'workflow', label: message('page.settings.chatExecutionWorkflow') },
		{ value: 'chat', label: message('page.settings.chatExecutionChat') },
		{ value: 'tree', label: message('chat.executionTypePicker.labelTree') },
	];

	let dirInput = $state('');
	let dirError = $state<string | null>(null);
	let dirSaving = $state(false);
	let dirAllowedRoots = $state<string[] | null>(null);
	let dirKnown = $state(false);
	let dirPinned = $state<string | undefined>(undefined);
	let recentDirs = $state<RecentDirectory[]>([]);
	let tabInput = $state('');
	let tabPreview = $state('');
	let hostInput = $state('');

	async function loadServerDirectories(): Promise<void> {
		const state = await fetchServerDirectories();
		if (!state) return;
		dirKnown = true;
		dirAllowedRoots = state.allowedRoots;
	}

	function refreshWorkspaceInputs(): void {
		dirInput = resolveDirectory() ?? '';
		tabInput = resolveTabName() ?? '';
		tabPreview = resolveTabLabel();
		hostInput = resolveHostPrefix() ?? '';
		recentDirs = readRecentDirectories();
	}

	// Switching applies in place: the layout remounts every page under the
	// new directory instead of reloading the browser tab, so other tabs
	// pinned to different workspaces are unaffected.
	function saveDirectory(): void {
		dirError = null;
		dirSaving = true;
		try {
			setDirectory(dirInput.trim() ? dirInput : undefined);
			refreshWorkspaceInputs();
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		} finally {
			dirSaving = false;
		}
	}

	function clearDirectory(): void {
		dirError = null;
		try {
			setDirectory(undefined);
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		}
		refreshWorkspaceInputs();
	}

	function switchRecent(directory: string): void {
		dirError = null;
		try {
			setDirectory(directory);
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		}
		refreshWorkspaceInputs();
	}

	function saveTabName(): void {
		dirError = null;
		try {
			setTabName(tabInput.trim() ? tabInput : undefined);
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		}
		refreshWorkspaceInputs();
	}

	function saveHostPrefix(): void {
		dirError = null;
		try {
			setHostPrefix(hostInput.trim() ? hostInput : undefined);
		} catch (error) {
			dirError = error instanceof Error ? error.message : String(error);
		}
		refreshWorkspaceInputs();
	}

	onMount(() => {
		dirPinned = pinnedDirectory();
		refreshWorkspaceInputs();
		void loadServerDirectories();
		const offDirectory = onDirectoryChange(() => refreshWorkspaceInputs());
		const offLabel = onWorkspaceLabelChange(() => refreshWorkspaceInputs());
		return () => {
			offDirectory();
			offLabel();
		};
	});
</script>

<div class="space-y-3">
	<Card
		title={t('page.settings.serverDirectory')}
		description={t('page.settings.serverDirectoryDesc')}
	>
		<Input
			id="server-directory"
			label={t('page.settings.serverDirectory')}
			bind:value={dirInput}
			placeholder={t('page.settings.serverDirectoryPlaceholder')}
			class="max-w-md"
		/>
		{#if dirError}
			<p class="mt-2 text-caption text-destructive">{dirError}</p>
		{/if}
		{#if dirPinned}
			<p class="mt-2 text-caption text-warning">
				{t('page.settings.serverDirectoryPinned')}
			</p>
		{/if}
		<p class="mt-2 text-caption text-muted-foreground">
			{#if dirKnown}
				{#if dirAllowedRoots !== null && dirAllowedRoots.length > 0}
					{t('page.settings.serverDirectoryAllowed', {
						roots: dirAllowedRoots.join(', '),
					})}
				{:else}
					{t('page.settings.serverDirectoryAllowAny')}
				{/if}
			{:else}
				{t('page.settings.serverDirectoryUnavailable')}
			{/if}
		</p>
		<div class="mt-3 flex gap-2">
			<Button size="sm" disabled={dirSaving || dirPinned !== undefined} onclick={saveDirectory}>
				{t('common.save')}
			</Button>
			<Button
				size="sm"
				variant="outline"
				disabled={dirPinned !== undefined}
				onclick={clearDirectory}
			>
				{t('page.settings.serverDirectoryClear')}
			</Button>
		</div>
		{#if recentDirs.length > 0}
			<p class="mt-4 block text-caption text-muted-foreground">
				{t('page.settings.recentDirectories')}
			</p>
			<div class="mt-1 flex max-w-md flex-col gap-1">
				{#each recentDirs as recent (recent.directory)}
					<button
						type="button"
						disabled={dirPinned !== undefined}
						onclick={() => switchRecent(recent.directory)}
						class="truncate rounded-md border border-border bg-muted/30 px-2.5 py-1.5 text-left text-body text-foreground transition-colors hover:bg-[hsl(var(--state-hover))] disabled:cursor-not-allowed disabled:opacity-60"
					>
						{recent.directory}
					</button>
				{/each}
			</div>
		{/if}
		<Input
			id="tab-label"
			label={t('page.settings.tabLabel')}
			bind:value={tabInput}
			placeholder={t('page.settings.tabLabelPlaceholder')}
			class="max-w-md"
		/>
		<p class="mt-2 text-caption text-muted-foreground">
			{t('page.settings.tabLabelDesc')}
			{#if tabPreview}
				<span class="text-foreground"> {tabPreview}</span>
			{/if}
		</p>
		<div class="mt-3 flex gap-2">
			<Button size="sm" variant="outline" onclick={saveTabName}>
				{t('common.save')}
			</Button>
		</div>
		<Input
			id="host-prefix"
			label={t('page.settings.hostPrefix')}
			bind:value={hostInput}
			placeholder={t('page.settings.hostPrefixPlaceholder')}
			class="max-w-md"
		/>
		<p class="mt-2 text-caption text-muted-foreground">
			{t('page.settings.hostPrefixDesc')}
		</p>
		<div class="mt-3 flex gap-2">
			<Button size="sm" variant="outline" onclick={saveHostPrefix}>
				{t('common.save')}
			</Button>
		</div>
	</Card>
	<Card title={t('page.settings.shell')}>
		<Switch
			checked={preferences.sidebarCollapsed}
			label={t('page.settings.collapseSidebar')}
			onchange={() => preferences.toggleSidebar()}
		/>
		<Switch
			checked={preferences.inspectorPinned}
			label={t('page.settings.keepInspectorDocked')}
			class="mt-2"
			onchange={() => preferences.toggleInspectorPinned()}
		/>
	</Card>
	<Card title={t('page.settings.sessionTitles')} description={t('page.settings.sessionTitlesDesc')}>
		<Select
			value={preferences.autoTitleMode}
			options={TITLE_MODE_OPTIONS}
			placeholder={t('page.settings.autoTitleMode')}
			class="w-56"
			onchange={(value) => preferences.setAutoTitleMode(value as AutoTitleMode)}
		/>
		<div class="mt-3">
			<Input
				id="title-model"
				label={t('page.settings.titleModel')}
				value={preferences.titleModel}
				placeholder={t('page.settings.titleModelPlaceholder')}
				disabled={preferences.autoTitleMode !== 'llm'}
				oninput={(event) =>
					preferences.setTitleModel((event.currentTarget as HTMLInputElement).value)}
				class="w-56"
			/>
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.titleModelDesc')}
			</p>
		</div>
	</Card>
	<Card title={t('page.settings.chatDefaults')} description={t('page.settings.chatDefaultsDesc')}>
		<Select
			value={preferences.chatExecutionType}
			options={CHAT_EXECUTION_OPTIONS}
			placeholder={t('page.settings.chatExecutionType')}
			class="w-56"
			onchange={(value) => preferences.setChatExecutionType(value as ChatExecutionPreference)}
		/>
	</Card>
	<Card title={t('page.settings.sidebarWidth')} description={t('page.settings.persistentNote')}>
		<div class="flex items-center gap-3">
			<Slider
				min="200"
				max="360"
				step="8"
				value={preferences.sidebarWidth}
				oninput={(value) => preferences.setSidebarWidth(value)}
				class="flex-1"
			/>
			<span class="w-12 shrink-0 text-right text-caption tabular-nums text-muted-foreground">
				{t('common.pixelValue', { value: preferences.sidebarWidth })}
			</span>
		</div>
	</Card>
</div>
