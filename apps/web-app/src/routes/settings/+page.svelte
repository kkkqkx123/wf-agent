<script lang="ts">
	import { onMount } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import type { ResolvedPathname } from '$app/types';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import RemoteServersPanel from '#lib/components/layout/RemoteServersPanel.svelte';
	import ShortcutsSettings from '#lib/components/layout/ShortcutsSettings.svelte';
	import UnsavedChangesDialog from '#lib/ui/components/UnsavedChangesDialog.svelte';
	import AppearanceSettings from '#lib/components/domain/settings/AppearanceSettings.svelte';
	import PortabilitySettings from '#lib/components/domain/settings/PortabilitySettings.svelte';
	import ServerSettings from '#lib/components/domain/settings/ServerSettings.svelte';
	import WorkspaceSettings from '#lib/components/domain/settings/WorkspaceSettings.svelte';
	import { behavior } from '#lib/stores/behavior.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t, message, type MessageKey } from '#lib/i18n';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { cn } from '#lib/ui/cn';

	const SECTIONS = [
		{
			id: 'appearance',
			label: message('page.settings.appearance'),
			icon: 'sun',
		},
		{
			id: 'shortcuts',
			label: message('page.settings.shortcuts'),
			icon: 'command',
		},
		{
			id: 'execution',
			label: message('page.settings.executionDefaults'),
			icon: 'activity',
		},
		{
			id: 'notifications',
			label: message('page.settings.notifications'),
			icon: 'bell',
		},
		{
			id: 'workspace',
			label: message('page.settings.workspace'),
			icon: 'sliders',
		},
		{
			id: 'remote',
			label: message('page.settings.remoteServers'),
			icon: 'monitor',
		},
		{
			id: 'portability',
			label: message('page.settings.portability'),
			icon: 'archive',
		},
	] as const;

	type SectionId = (typeof SECTIONS)[number]['id'];

	interface SettingsTopic {
		section: SectionId;
		label: MessageKey;
		keywords: string[];
	}

	const SETTINGS_TOPICS: SettingsTopic[] = [
		{
			section: 'appearance',
			label: 'page.settings.theme',
			keywords: ['theme', 'dark', 'light', 'system', '主题', '暗色', '亮色', '外观'],
		},
		{
			section: 'appearance',
			label: 'page.settings.themePreset',
			keywords: ['preset', 'paper', 'slate', 'warm', '主题', '预设'],
		},
		{
			section: 'appearance',
			label: 'page.settings.accent',
			keywords: ['accent', 'color', '强调色', '颜色'],
		},
		{
			section: 'appearance',
			label: 'page.settings.interfaceFontSize',
			keywords: ['font size', 'text', 'type', '字号', '字体', '文字'],
		},
		{
			section: 'appearance',
			label: 'page.settings.interfaceDensity',
			keywords: ['density', 'spacing', 'compact', 'comfortable', '密度', '间距', '紧凑'],
		},
		{
			section: 'appearance',
			label: 'page.settings.toolOutput',
			keywords: ['tool output', 'preview', 'summary', '工具输出', '摘要'],
		},
		{
			section: 'appearance',
			label: 'page.settings.accessibility',
			keywords: ['accessibility', 'motion', 'contrast', '无障碍', '动效'],
		},
		{
			section: 'shortcuts',
			label: 'page.settings.shortcuts',
			keywords: ['shortcut', 'keybinding', 'hotkey', '快捷键', '键位'],
		},
		{
			section: 'execution',
			label: 'page.settings.executionDefaults',
			keywords: ['execution', 'default', 'agent', 'workflow', '执行', '默认'],
		},
		{
			section: 'execution',
			label: 'page.settings.autoTitleMode',
			keywords: ['auto title', 'title', '自动标题'],
		},
		{
			section: 'execution',
			label: 'page.settings.paging',
			keywords: ['page size', 'paging', '分页', '每页'],
		},
		{
			section: 'notifications',
			label: 'page.settings.notifications',
			keywords: ['notification', 'toast', 'alert', '通知', '提醒'],
		},
		{
			section: 'workspace',
			label: 'page.settings.collapseSidebar',
			keywords: ['sidebar', 'workspace', 'inspector', '侧栏', '工作区', '检查器'],
		},
		{
			section: 'remote',
			label: 'page.settings.remoteServers',
			keywords: ['remote', 'server', 'ssh', '远程', '服务器'],
		},
		{
			section: 'portability',
			label: 'page.settings.backup',
			keywords: ['backup', 'export', 'import', '备份', '导出', '导入'],
		},
		{
			section: 'portability',
			label: 'page.settings.retention',
			keywords: ['retention', 'cleanup', '保留', '清理'],
		},
	];

	let settingsQuery = $state('');

	const searchResults = $derived.by(() => {
		const needle = settingsQuery.trim().toLowerCase();
		if (!needle) return [];
		return SETTINGS_TOPICS.filter((topic) => {
			if (t(topic.label).toLowerCase().includes(needle)) return true;
			return topic.keywords.some((keyword) => keyword.toLowerCase().includes(needle));
		});
	});

	function sectionLabel(id: SectionId): string {
		return SECTIONS.find((item) => item.id === id)?.label() ?? id;
	}

	const requestedSection = parseListParams(page.url as unknown as URL).tab;
	let section = $state<(typeof SECTIONS)[number]['id']>(
		requestedSection === 'shortcuts' ||
			requestedSection === 'execution' ||
			requestedSection === 'notifications' ||
			requestedSection === 'workspace' ||
			requestedSection === 'remote' ||
			requestedSection === 'portability'
			? requestedSection
			: 'appearance',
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

	let unsavedOpen = $state(false);
	let unsavedBusy = $state(false);
	let pendingNavUrl = $state<string | null>(null);

	async function saveBehavior(): Promise<void> {
		await behavior.save();
		if (behavior.error) {
			toasts.error(t('page.settings.prefsSaveFailed'), behavior.error);
		} else {
			toasts.success(t('page.settings.prefsSaved'));
		}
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
			if (behavior.error) return;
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
			unsavedOpen = false;
			proceedPending();
		} finally {
			unsavedBusy = false;
		}
	}

	onMount(() => {
		void behavior.load();
		const guardUnload = (event: BeforeUnloadEvent): void => {
			if (behavior.dirty) event.preventDefault();
		};
		window.addEventListener('beforeunload', guardUnload);
		return () => window.removeEventListener('beforeunload', guardUnload);
	});

	// Server-preference edits are explicit, so leaving the page asks first.
	beforeNavigate((navigation) => {
		if (navigation.willUnload) return;
		if (!behavior.dirty) return;
		navigation.cancel();
		pendingNavUrl = navigation.to?.url.toString() ?? null;
		unsavedOpen = true;
	});
</script>

<PageShell title={t('page.settings.title')} contentClass="overflow-hidden">
	{#snippet actions()}
		{#if serverSection}
			{#if behavior.dirty}
				<span
					class="rounded border border-warning/40 bg-warning/10 px-1.5 py-0.5 text-micro text-warning"
					>{t('page.settings.unsaved')}</span
				>
			{/if}
			<Button
				variant="outline"
				size="sm"
				disabled={behavior.saving || serverUnreachable}
				onclick={() => void restoreBehavior()}
			>
				<Icon name="history" size={13} />
				{t('page.settings.restoreDefaults')}
			</Button>
			<Button
				size="sm"
				disabled={behavior.saving || serverUnreachable}
				onclick={() => void saveBehavior()}
			>
				<Icon name="check" size={13} />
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
					size={13}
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
						<Icon name="x" size={12} />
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
									name={SECTIONS.find((item) => item.id === result.section)?.icon ?? 'sliders'}
									size={14}
									class="shrink-0 text-muted-foreground"
								/>
								<span class="min-w-0 flex-1 truncate">{t(result.label)}</span>
								<span class="shrink-0 truncate text-micro text-muted-foreground">
									{sectionLabel(result.section)}
								</span>
							</button>
						{/each}
					{/if}
				{:else}
					{#each SECTIONS as item (item.id)}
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
							<Icon name={item.icon} size={15} />
							<span class="truncate">{item.label()}</span>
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
				</div>
			{:else if section === 'remote'}
				<div class="space-y-3">
					<RemoteServersPanel />
				</div>
			{:else if section === 'portability'}
				<PortabilitySettings />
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
