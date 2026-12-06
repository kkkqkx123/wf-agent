<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import PageHeader from '#lib/components/layout/PageHeader.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { health } from '#lib/stores/health.svelte';
	import { ui } from '#lib/stores/ui.svelte';
	import {
		onDirectoryChange,
		readRecentDirectories,
		resolveDirectory,
		setDirectory,
		shortWorkspaceName,
		type RecentDirectory,
	} from '#lib/api/workspace';
	import { t } from '#lib/i18n';
	import { cn } from '#lib/ui/cn';

	const ONBOARDING_KEY = 'wf-onboarding';

	interface OnboardingState {
		chat: boolean;
		dismissed: boolean;
	}

	let recent = $state<RecentDirectory[]>([]);
	let workspaceDir = $state<string | undefined>(undefined);
	let onboarding = $state<OnboardingState>({ chat: false, dismissed: false });

	function readOnboarding(): OnboardingState {
		try {
			const raw = localStorage.getItem(ONBOARDING_KEY);
			if (!raw) return { chat: false, dismissed: false };
			const parsed = JSON.parse(raw) as Partial<OnboardingState>;
			return { chat: parsed.chat === true, dismissed: parsed.dismissed === true };
		} catch {
			return { chat: false, dismissed: false };
		}
	}

	function writeOnboarding(next: OnboardingState): void {
		onboarding = next;
		try {
			localStorage.setItem(ONBOARDING_KEY, JSON.stringify(next));
		} catch {
			// Storage is optional; the checklist still works for this session.
		}
	}

	function markChat(): void {
		if (!onboarding.chat) writeOnboarding({ ...onboarding, chat: true });
	}

	function dismissOnboarding(): void {
		writeOnboarding({ ...onboarding, dismissed: true });
	}

	function refreshWorkspace(): void {
		workspaceDir = resolveDirectory();
	}

	onMount(() => {
		refreshWorkspace();
		recent = readRecentDirectories();
		onboarding = readOnboarding();
		const offDirectory = onDirectoryChange(() => {
			refreshWorkspace();
			recent = readRecentDirectories();
		});
		return offDirectory;
	});

	const appearanceDone = $derived(
		preferences.theme !== 'system' ||
			preferences.themePreset !== 'default' ||
			preferences.accent !== 'orange' ||
			preferences.fontSize !== 'default' ||
			preferences.density !== 'default',
	);
	const workspaceDone = $derived(!!workspaceDir);
	const allDone = $derived(appearanceDone && workspaceDone && onboarding.chat);
	const showOnboarding = $derived(!onboarding.dismissed && !allDone);

	function openChat(): void {
		markChat();
		void goto(resolve('/chat'));
	}

	function openDashboard(): void {
		void goto(resolve('/dashboard'));
	}

	function openRecent(entry: RecentDirectory): void {
		try {
			setDirectory(entry.directory);
		} catch {
			// Invalid stored history should not block navigation.
		}
		markChat();
		void goto(resolve('/chat'));
	}

	function chooseWorkspace(): void {
		void goto(resolve('/settings?tab=workspace'));
	}

	const statusLabel = $derived(
		health.status === 'online'
			? t('layout.statusBar.apiOnline')
			: health.status === 'offline'
				? t('layout.statusBar.apiOffline')
				: t('layout.statusBar.apiChecking'),
	);
</script>

<div class="page-container h-full overflow-y-auto">
	<PageHeader title={t('page.start.title')} description={t('page.start.description')} />

	<div class="page-content space-y-4 pb-6">
		<section class="surface relative overflow-hidden rounded-xl p-5">
			<div class="flex flex-col gap-5 lg:flex-row lg:items-center lg:justify-between">
				<div class="min-w-0">
					<div
						class="mb-3 flex h-9 w-9 items-center justify-center rounded-lg bg-brand text-brand-foreground"
					>
						<Icon name="sparkles" size={18} />
					</div>
					<h2 class="text-heading font-semibold text-foreground">{t('page.start.welcome')}</h2>
					<p class="mt-1 max-w-xl text-body text-muted-foreground">
						{t('page.start.welcomeDesc')}
					</p>
				</div>
				<div class="flex shrink-0 flex-wrap gap-2">
					<Button variant="brand" size="md" onclick={openChat}>
						<Icon name="play" size={14} />
						{t('page.start.newChat')}
					</Button>
					<Button variant="outline" size="md" onclick={openDashboard}>
						<Icon name="gauge" size={14} />
						{t('page.start.openDashboard')}
					</Button>
				</div>
			</div>
		</section>

		<div class="grid gap-4 lg:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)]">
			<div class="space-y-4">
				<Card title={t('page.start.recent')}>
					{#if recent.length === 0}
						<p class="py-3 text-caption text-muted-foreground">{t('page.start.recentEmpty')}</p>
					{:else}
						<ul class="-mx-2 space-y-1">
							{#each recent.slice(0, 5) as entry (entry.directory)}
								<li>
									<button
										type="button"
										class="flex w-full items-center gap-3 rounded-md px-2 py-2 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
										title={entry.directory}
										onclick={() => openRecent(entry)}
									>
										<span
											class="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground"
										>
											<Icon name="folder" size={14} />
										</span>
										<span class="min-w-0 flex-1">
											<span class="block truncate text-body text-foreground">
												{shortWorkspaceName(entry.directory) || entry.directory}
											</span>
											<span class="block truncate text-micro text-muted-foreground">
												{entry.directory}
											</span>
										</span>
										<span class="shrink-0 text-micro text-muted-foreground">
											{t('page.start.useWorkspace')}
										</span>
									</button>
								</li>
							{/each}
						</ul>
					{/if}
				</Card>

				<Card title={t('page.start.quickActions')}>
					<div class="grid grid-cols-2 gap-2 sm:grid-cols-4">
						<Button variant="outline" size="sm" onclick={openChat}>
							<Icon name="sparkles" size={13} />
							{t('config.navigation.chat')}
						</Button>
						<Button variant="outline" size="sm" onclick={() => void goto(resolve('/executions'))}>
							<Icon name="activity" size={13} />
							{t('page.start.actionExecutions')}
						</Button>
						<Button variant="outline" size="sm" onclick={() => void goto(resolve('/templates'))}>
							<Icon name="template" size={13} />
							{t('page.start.actionTemplates')}
						</Button>
						<Button variant="outline" size="sm" onclick={() => void goto(resolve('/rag'))}>
							<Icon name="layers" size={13} />
							{t('page.start.actionKnowledge')}
						</Button>
					</div>
				</Card>
			</div>

			<div class="space-y-4">
				{#if showOnboarding}
					<Card title={t('page.start.onboarding')} description={t('page.start.onboardingDesc')}>
						<ol class="space-y-2">
							{@render step(appearanceDone, t('page.start.stepAppearance'), () =>
								ui.setQuickSettingsOpen(true),
							)}
							{@render step(workspaceDone, t('page.start.stepWorkspace'), chooseWorkspace)}
							{@render step(onboarding.chat, t('page.start.stepChat'), openChat)}
						</ol>
						<div class="mt-3 flex items-center justify-between gap-2 border-t border-border pt-3">
							<span class="text-micro text-muted-foreground">
								{appearanceDone && workspaceDone && onboarding.chat
									? t('page.start.onboardingDone')
									: ''}
							</span>
							<Button variant="ghost" size="sm" onclick={dismissOnboarding}>
								{t('page.start.dismissOnboarding')}
							</Button>
						</div>
					</Card>
				{/if}

				<Card title={t('page.start.status')}>
					<div class="space-y-3">
						<div class="flex items-center gap-2 text-caption">
							<span
								class={cn(
									'h-1.5 w-1.5 rounded-full',
									health.status === 'online'
										? 'bg-success'
										: health.status === 'offline'
											? 'bg-destructive'
											: 'bg-warning',
								)}
							></span>
							<span class="text-foreground">{statusLabel}</span>
						</div>
						<div class="flex items-start gap-2 text-caption">
							<Icon name="folder" size={13} class="mt-0.5 shrink-0 text-muted-foreground" />
							<div class="min-w-0">
								<div class="text-micro uppercase tracking-wide text-muted-foreground">
									{t('page.start.currentWorkspace')}
								</div>
								<div class="truncate text-foreground" title={workspaceDir}>
									{workspaceDir || t('page.start.noWorkspace')}
								</div>
							</div>
						</div>
						<Button variant="outline" size="sm" onclick={chooseWorkspace}>
							<Icon name="sliders" size={13} />
							{t('page.start.chooseWorkspace')}
						</Button>
					</div>
				</Card>
			</div>
		</div>
	</div>
</div>

{#snippet step(done: boolean, label: string, action: () => void)}
	<li>
		<button
			type="button"
			class="flex w-full items-center gap-2 rounded-md px-1 py-1.5 text-left transition-colors hover:bg-[hsl(var(--state-hover))]"
			onclick={action}
		>
			<span
				class={cn(
					'flex h-5 w-5 shrink-0 items-center justify-center rounded-full border',
					done
						? 'border-success bg-success/15 text-success'
						: 'border-border text-muted-foreground',
				)}
			>
				{#if done}
					<Icon name="check" size={12} />
				{:else}
					<Icon name="chevron-right" size={12} />
				{/if}
			</span>
			<span
				class={cn('text-caption', done ? 'text-muted-foreground line-through' : 'text-foreground')}
			>
				{label}
			</span>
		</button>
	</li>
{/snippet}
