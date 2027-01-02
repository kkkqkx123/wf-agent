<script lang="ts">
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import ModelsPanel from '#lib/components/domain/resources/ModelsPanel.svelte';
	import ProbeConsole from '#lib/components/domain/resources/ProbeConsole.svelte';
	import ToolsPanel from '#lib/components/domain/resources/ToolsPanel.svelte';
	import ScriptsPanel from '#lib/components/domain/resources/ScriptsPanel.svelte';
	import SkillsPanel from '#lib/components/domain/resources/SkillsPanel.svelte';
	import ToolRunDialog from '#lib/components/domain/resources/ToolRunDialog.svelte';
	import SkillContentDialog from '#lib/components/domain/resources/SkillContentDialog.svelte';
	import {
		listModelProfiles,
		listProviders,
		listScripts,
		listSkills,
		listTools,
		setSkillEnabled,
		setToolEnabled,
	} from '#lib/services/resources';
	import { listAuthProviders, logoutAuth, type AuthProviderStatus } from '#lib/services/auth';
	import AuthLoginDialog from '#lib/components/domain/resources/AuthLoginDialog.svelte';
	import AuthProvidersPanel from '#lib/components/domain/resources/AuthProvidersPanel.svelte';
	import type { ModelProfile, Provider, Script, Skill, Tool } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { SectionLoader } from '#lib/stores/section-loader.svelte';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import {
		parseDefinitionChange,
		watchDefinitionInvalidation,
	} from '#lib/services/list-invalidation';
	import { showImpactToast } from '#lib/services/dependencies';
	import { message, t } from '#lib/i18n';
	import { onMount, untrack } from 'svelte';
	import { page } from '$app/state';

	const TABS = [
		{ id: 'models', label: message('config.navigation.models') },
		{ id: 'tools', label: message('config.navigation.tools') },
		{ id: 'scripts', label: message('config.navigation.scripts') },
		{ id: 'skills', label: message('config.navigation.skills') },
		{ id: 'probe', label: message('config.navigation.probe') },
	];

	const requestedTab = parseListParams(page.url as unknown as URL).tab;
	let tab = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'models',
	);

	$effect(() => {
		gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'models' ? '' : tab,
		});
	});
	let modelProfiles = $state<ModelProfile[]>([]);
	let providers = $state<Provider[]>([]);
	let tools = $state<Tool[]>([]);
	let scripts = $state<Script[]>([]);
	let toolsHasMore = $state(false);
	let scriptsHasMore = $state(false);
	let loadingMore = $state(false);
	let skills = $state<Skill[]>([]);
	let authProviders = $state<AuthProviderStatus[]>([]);
	let authBusyId = $state<string | null>(null);
	let authDialogOpen = $state(false);
	let activeAuthProvider = $state<AuthProviderStatus | null>(null);

	const segments = new SectionLoader();

	let toolEnabled = $state<Record<string, boolean>>({});
	let skillEnabled = $state<Record<string, boolean>>({});

	let toolDialogOpen = $state(false);
	let activeTool = $state<Tool | null>(null);

	let skillDialogOpen = $state(false);
	let activeSkill = $state<Skill | null>(null);

	/** Resource kinds this page renders; other definition events stay out. */
	const RESOURCE_EVENT_KINDS = new Set(['tool', 'script', 'skill', 'profile', 'auth']);

	onMount(() => {
		// Another tab or the TUI toggling a tool/skill, saving a profile or
		// completing auth broadcasts DEFINITION_CHANGED; refresh the visible
		// section so this page converges without a manual reload. Every event
		// in the debounce window is inspected so one unrelated definition
		// cannot mask a resource change; events without a parsable kind
		// reload conservatively.
		return watchDefinitionInvalidation((events) => {
			const relevant = events.some((event) => {
				const kind = parseDefinitionChange(event).kind;
				return kind === null || RESOURCE_EVENT_KINDS.has(kind);
			});
			if (relevant) void reload();
		});
	});

	$effect(() => {
		const current = tab;
		// Only the tab drives loading: reading rows inside the effect would
		// make every data assignment retrigger it.
		void untrack(() => loadTab(current));
	});

	/** The models tab and the probe target picker share one section so the
	 * probe console never leaves the models tab half-loaded. */
	async function loadModels(): Promise<void> {
		const [profiles, providerList, authList] = await Promise.all([
			listModelProfiles(),
			listProviders().catch(() => [] as Provider[]),
			listAuthProviders().catch(() => [] as AuthProviderStatus[]),
		]);
		modelProfiles = profiles;
		providers = providerList;
		authProviders = authList;
	}

	async function loadSection(current: string): Promise<void> {
		if (current === 'models') {
			await loadModels();
		} else if (current === 'tools') {
			const toolPage = await listTools({ limit: 200, offset: 0 });
			tools = toolPage.items;
			toolsHasMore = toolPage.hasMore;
			toolEnabled = Object.fromEntries(tools.map((tool) => [tool.id, tool.enabled]));
		} else if (current === 'scripts') {
			const scriptPage = await listScripts({ limit: 200, offset: 0 });
			scripts = scriptPage.items;
			scriptsHasMore = scriptPage.hasMore;
		} else {
			skills = await listSkills();
			skillEnabled = Object.fromEntries(skills.map((skill) => [skill.id, skill.enabled]));
		}
	}


	async function loadMoreTools(): Promise<void> {
		if (loadingMore || !toolsHasMore) return;
		loadingMore = true;
		try {
			const page = await listTools({ limit: 200, offset: tools.length });
			const known = new Set(tools.map((tool) => tool.id));
			const next = page.items.filter((tool) => !known.has(tool.id));
			tools = [...tools, ...next];
			toolsHasMore = page.hasMore;
			toolEnabled = {
				...toolEnabled,
				...Object.fromEntries(next.map((tool) => [tool.id, tool.enabled])),
			};
		} catch (e) {
			toasts.error(t('page.resources.loadFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			loadingMore = false;
		}
	}

	async function loadMoreScripts(): Promise<void> {
		if (loadingMore || !scriptsHasMore) return;
		loadingMore = true;
		try {
			const page = await listScripts({ limit: 200, offset: scripts.length });
			const known = new Set(scripts.map((script) => script.id));
			scripts = [...scripts, ...page.items.filter((script) => !known.has(script.id))];
			scriptsHasMore = page.hasMore;
		} catch (e) {
			toasts.error(t('page.resources.loadFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			loadingMore = false;
		}
	}

	function hasRows(current: string): boolean {
		if (current === 'models') return modelProfiles.length > 0 || providers.length > 0;
		if (current === 'tools') return tools.length > 0;
		if (current === 'scripts') return scripts.length > 0;
		return skills.length > 0;
	}

	async function loadTab(current: string): Promise<void> {
		// The console fetches nothing up front: every request in it is
		// operator-triggered, so switching tabs must not show a skeleton. It
		// still needs the profile list for its target picker.
		if (current === 'probe') {
			await segments.loadOnce('models', loadModels);
			return;
		}
		// Manual refreshes keep old rows on screen while the refetch runs.
		const background = hasRows(current);
		const result = await segments.loadOnce(current, () => loadSection(current), {
			background,
		});
		if (!result.ok && background && result.error) {
			toasts.error(t('page.resources.loadFailed'), result.error);
		}
	}

	async function reload(): Promise<void> {
		segments.invalidate();
		await loadTab(tab);
	}

	async function toggleTool(id: string, checked: boolean): Promise<void> {
		const previous = toolEnabled[id] ?? false;
		toolEnabled = { ...toolEnabled, [id]: checked };
		try {
			const report = await setToolEnabled(id, checked);
			if (report) showImpactToast(report);
		} catch (e) {
			toolEnabled = { ...toolEnabled, [id]: previous };
			toasts.error(
				t('page.resources.toolToggleFailed'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function toggleSkill(name: string, checked: boolean): Promise<void> {
		const previous = skillEnabled[name] ?? false;
		skillEnabled = { ...skillEnabled, [name]: checked };
		try {
			const report = await setSkillEnabled(name, checked);
			if (report) showImpactToast(report);
		} catch (e) {
			skillEnabled = { ...skillEnabled, [name]: previous };
			toasts.error(
				t('page.resources.skillToggleFailed'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	function openToolDialog(tool: Tool): void {
		activeTool = tool;
		toolDialogOpen = true;
	}

	function openSkillDialog(skill: Skill): void {
		activeSkill = skill;
		skillDialogOpen = true;
	}

	function openAuthDialog(provider: AuthProviderStatus): void {
		activeAuthProvider = provider;
		authDialogOpen = true;
	}

	async function logoutAuthProvider(provider: AuthProviderStatus): Promise<void> {
		authBusyId = provider.id;
		try {
			await logoutAuth(provider.id);
			toasts.success(t('page.resources.auth.logoutSucceeded'));
			authProviders = await listAuthProviders().catch(() => authProviders);
		} catch (e) {
			toasts.error(
				t('page.resources.auth.logoutFailed'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			authBusyId = null;
		}
	}

	async function refreshAuthProviders(): Promise<void> {
		try {
			authProviders = await listAuthProviders();
		} catch {
			authProviders = [];
		}
	}
</script>

<PageShell
	title={t('page.resources.title')}
	contentId="resources-panel"
	refreshing={segments.refreshing}
	onrefresh={() => void reload()}
>
	{#snippet tabs(panelId: string)}
		<Segmented items={TABS} bind:value={tab} {panelId} />
	{/snippet}

	<PageState
		loading={segments.loading}
		error={segments.error}
		errorTitle={t('page.resources.loadFailed')}
		skeleton={tab === 'scripts' ? 'table' : 'cards'}
		onretry={() => void loadTab(tab)}
	>
		{#if tab === 'models'}
			<div class="space-y-3">
				<AuthProvidersPanel
					providers={authProviders}
					busyId={authBusyId}
					onconnect={openAuthDialog}
					onlogout={(provider) => void logoutAuthProvider(provider)}
				/>
				<ModelsPanel {modelProfiles} {providers} />
			</div>
		{:else if tab === 'probe'}
			<ProbeConsole
				profiles={modelProfiles.map((profile) => ({ id: profile.id, name: profile.name }))}
			/>
		{:else if tab === 'tools'}
			<div class="space-y-3">
				<ToolsPanel
					{tools}
					{toolEnabled}
					ontoggle={(id, checked) => void toggleTool(id, checked)}
					onrun={openToolDialog}
				/>
				{#if toolsHasMore}
					<div class="flex items-center justify-center gap-2">
						<span class="text-caption text-muted-foreground">
							{t('page.resources.loadedCount', { count: tools.length })}
						</span>
						<Button
							variant="outline"
							size="sm"
							disabled={loadingMore}
							onclick={() => void loadMoreTools()}
						>
							{loadingMore ? t('page.resources.loadingMore') : t('page.resources.loadMore')}
						</Button>
					</div>
				{/if}
			</div>
		{:else if tab === 'scripts'}
			<div class="space-y-3">
				<ScriptsPanel {scripts} />
				{#if scriptsHasMore}
					<div class="flex items-center justify-center gap-2">
						<span class="text-caption text-muted-foreground">
							{t('page.resources.loadedCount', { count: scripts.length })}
						</span>
						<Button
							variant="outline"
							size="sm"
							disabled={loadingMore}
							onclick={() => void loadMoreScripts()}
						>
							{loadingMore ? t('page.resources.loadingMore') : t('page.resources.loadMore')}
						</Button>
					</div>
				{/if}
			</div>
		{:else}
			<SkillsPanel
				{skills}
				{skillEnabled}
				ontoggle={(id, checked) => void toggleSkill(id, checked)}
				onview={openSkillDialog}
			/>
		{/if}
	</PageState>
</PageShell>

<ToolRunDialog bind:open={toolDialogOpen} tool={activeTool} />

<SkillContentDialog bind:open={skillDialogOpen} skill={activeSkill} />

<AuthLoginDialog
	bind:open={authDialogOpen}
	provider={activeAuthProvider}
	ondone={() => void refreshAuthProviders()}
/>
