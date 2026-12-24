<script lang="ts">
	import { onMount } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import type { ResolvedPathname } from '$app/types';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import AcpAgentsSettings from '#lib/components/domain/settings/AcpAgentsSettings.svelte';
	import RemoteServersPanel from '#lib/components/layout/RemoteServersPanel.svelte';
	import ShortcutsSettings from '#lib/components/layout/ShortcutsSettings.svelte';
	import UnsavedChangesDialog from '#lib/ui/components/UnsavedChangesDialog.svelte';
	import AppearanceSettings from '#lib/components/domain/settings/AppearanceSettings.svelte';
	import PortabilitySettings from '#lib/components/domain/settings/PortabilitySettings.svelte';
	import GitShortcutsSettings from '#lib/components/domain/settings/GitShortcutsSettings.svelte';
	import GitSettings from '#lib/components/domain/settings/GitSettings.svelte';
	import ServerSettings from '#lib/components/domain/settings/ServerSettings.svelte';
	import WorkspaceSettings from '#lib/components/domain/settings/WorkspaceSettings.svelte';
	import { behavior } from '#lib/stores/behavior.svelte';
	import { retention } from '#lib/stores/retention.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { cn } from '#lib/ui/cn';
	import {
		SETTINGS_SECTIONS,
		settingsSection,
		settingsSectionFromTab,
		type SettingsSectionId,
	} from '#lib/settings/sections';
	import { searchSettings } from '#lib/settings/search';

	// Section ids are addressable through `?tab=`, so an unknown value falls
	// back to the first section instead of an empty pane.
	let section = $state<SettingsSectionId>(
		settingsSectionFromTab(parseListParams(page.url as unknown as URL).tab),
	);

	$effect(() => {
		gotoWithParams(page.url as unknown as URL, {
			tab: section === 'appearance' ? '' : section,
		});
	});

	// Only the execution and notification sections persist in the server
	// cross-device behavior track; the rest apply instantly in this browser.
	const serverSection = $derived(section === 'execution' || section === 'notifications');
	// Server controls stay disabled until the backend document arrives.
	const serverUnreachable = $derived(!behavior.loaded && behavior.error !== null);

	let settingsQuery = $state('');

	const searchResults = $derived(searchSettings(settingsQuery, (key) => t(key)));

	let unsavedOpen = $state(false);
	let unsavedBusy = $state(false);
	let pendingNavUrl = $state<string | null>(null);

	// Server-preference edits are explicit, so leaving the page asks first.
	// The retention policy edits the same shared save action through its own
	// session store, so its dirty state joins the guard here.
	const serverDirty = $derived(behavior.dirty || retention.dirty);

	// Settings feedback goes through toast notifications rather than a
	// page-level tri-state, since each section saves on its own.
	async function saveBehavior(): Promise<void> {
		await behavior.save();
		if (behavior.error) {
			toasts.error(t('page.settings.prefsSaveFailed'), behavior.error);
			return;
		}
		if (retention.dirty) {
			await retention.save();
			if (retention.error) {
				toasts.error(t('page.settings.retentionSaveFailed'), retention.error);
				return;
			}
		}
		toasts.success(t('page.settings.prefsSaved'));
	}

	async function restoreBehavior(): Promise<void> {
		await behavior.restoreDefaults();
		if (behavior.error) {
			toasts.error(t('page.settings.restoreFailed'), behavior.error);
		} else {
			toasts.success(t('page.settings.defaultsRestored'));
		}
	}

	function proceedPending(): void {
		const target = pendingNavUrl;
		pendingNavUrl = null;
		// The target replays an intercepted navigation URL, which already carries the base.
		if (target) void goto(target as ResolvedPathname);
	}

	async function saveAndProceed(): Promise<void> {
		unsavedBusy = true;
		try {
			await saveBehavior();
			if (behavior.error || retention.error) return;
			unsavedOpen = false;
			proceedPending();
		} finally {
			unsavedBusy = false;
		}
	}

	async function discardAndProceed(): Promise<void> {
		unsavedBusy = true;
		try {
			await behavior.load();
			// Drop pending retention edits by re-reading the stored document;
			// a failed reload keeps them pending so the guard stays honest.
			try {
				await retention.load();
			} catch (error) {
				toasts.error(
					t('page.settings.retentionSaveFailed'),
					error instanceof Error ? error.message : String(error),
				);
			}
			unsavedOpen = false;
			proceedPending();
		} finally {
			unsavedBusy = false;
		}
	}

	onMount(() => {
		void behavior.load();
		const guardUnload = (event: BeforeUnloadEvent): void => {
			if (serverDirty) event.preventDefault();
		};
		window.addEventListener('beforeunload', guardUnload);
		return () => window.removeEventListener('beforeunload', guardUnload);
	});

	// Server-preference edits are explicit, so leaving the page asks first.
	beforeNavigate((navigation) => {
		if (navigation.willUnload) return;
		if (!serverDirty) return;
		navigation.cancel();
		pendingNavUrl = navigation.to?.url.toString() ?? null;
		unsavedOpen = true;
	});
</script>

<PageShell title={t('page.settings.title')} contentClass="overflow-hidden">
	{#snippet actions()}
		{#if serverSection}
			{#if serverDirty}
				<Chip tone="warning">{t('page.settings.unsaved')}</Chip>
			{/if}
			<Button
				variant="outline"
				size="sm"
				disabled={behavior.saving || serverUnreachable}
				onclick={() => void restoreBehavior()}
			>
				<Icon name="history" size="sm" />
				{t('page.settings.restoreDefaults')}
			</Button>
			<Button
				size="sm"
				disabled={behavior.saving || serverUnreachable}
				onclick={() => void saveBehavior()}
			>
				<Icon name="check" size="sm" />
				{behavior.saving ? t('page.settings.saving') : t('page.settings.saveServerPrefs')}
			</Button>
		{:else}
			<span class="text-caption text-muted-foreground">
				{t('page.settings.localPrefsApplyInstantly')}
			</span>
		{/if}
	{/snippet}

	<div class="grid h-full min-h-0 gap-3 lg:grid-cols-[14rem_minmax(0,1fr)]">
		<div class="space-y-2">
			<div class="relative">
				<Icon
					name="search"
					size="sm"
					class="pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-muted-foreground"
				/>
				<Input
					bind:value={settingsQuery}
					size="sm"
					placeholder={t('page.settings.searchPlaceholder')}
					aria-label={t('page.settings.searchPlaceholder')}
					class="pr-7 pl-7"
				/>
				{#if settingsQuery}
					<button
						type="button"
						class="absolute top-1/2 right-1.5 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:text-foreground"
						aria-label={t('common.close')}
						onclick={() => (settingsQuery = '')}
					>
						<Icon name="x" size="xs" />
					</button>
				{/if}
			</div>

			<nav class="space-y-1 overflow-y-auto">
				{#if settingsQuery.trim()}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t('page.settings.searchResults')}
					</p>
					{#if searchResults.length === 0}
						<p class="px-2 py-2 text-caption text-muted-foreground">
							{t('page.settings.searchEmpty', { query: settingsQuery.trim() })}
						</p>
					{:else}
						{#each searchResults as result (`${result.section}:${result.label}`)}
							<button
								type="button"
								onclick={() => {
									section = result.section;
									settingsQuery = '';
								}}
								class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-body transition-colors hover:bg-[hsl(var(--state-hover))]"
							>
								<Icon
									name={settingsSection(result.section).icon}
									size="sm"
									class="shrink-0 text-muted-foreground"
								/>
								<span class="min-w-0 flex-1 truncate">{t(result.label)}</span>
								<span class="shrink-0 truncate text-micro text-muted-foreground">
									{t(settingsSection(result.section).label)}
								</span>
							</button>
						{/each}
					{/if}
				{:else}
					{#each SETTINGS_SECTIONS as item (item.id)}
						<button
							type="button"
							onclick={() => (section = item.id)}
							class={cn(
								'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-body transition-colors',
								section === item.id
									? 'bg-[hsl(var(--state-selected))] font-medium text-foreground'
									: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground',
							)}
						>
							<Icon name={item.icon} size="md" />
							<span class="truncate">{t(item.label)}</span>
						</button>
					{/each}
				{/if}
			</nav>
		</div>

		<div class="min-h-0 overflow-y-auto pb-2">
			{#if section === 'appearance'}
				<AppearanceSettings />
			{:else if section === 'shortcuts'}
				<div class="space-y-3">
					<ShortcutsSettings />
					<GitShortcutsSettings />
				</div>
			{:else if section === 'remote'}
				<div class="space-y-3">
					<RemoteServersPanel />
				</div>
			{:else if section === 'acp'}
				<AcpAgentsSettings />
			{:else if section === 'portability'}
				<PortabilitySettings />
			{:else if section === 'git'}
				<GitSettings />
			{:else if section === 'execution' || section === 'notifications'}
				<ServerSettings {section} />
			{:else}
				<WorkspaceSettings />
			{/if}
		</div>
	</div>
</PageShell>

<UnsavedChangesDialog
	bind:open={unsavedOpen}
	description={t('page.settings.unsavedDialogDesc')}
	saveLabel={t('page.settings.saveLeave')}
	busy={unsavedBusy}
	ondiscard={() => void discardAndProceed()}
	onsave={() => void saveAndProceed()}
/>
