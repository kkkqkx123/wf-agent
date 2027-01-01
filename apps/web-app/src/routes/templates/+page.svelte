<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { ResolvedPathname } from '$app/types';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import { LIST_GRID } from '#lib/ui/components/variants';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import TemplateImportDialog from '#lib/components/domain/TemplateImportDialog.svelte';
	import StarterPanel from '#lib/components/domain/StarterPanel.svelte';
	import {
		cloneTemplate,
		importTemplate,
		listFeaturedTemplates,
		listTemplates,
		recordTemplateUsage,
	} from '#lib/services/templates';
	import type { Template, TemplateKind } from '#lib/types/models';
	import { watchDefinitionInvalidation } from '#lib/services/list-invalidation';
	import { toasts } from '#lib/stores/toast.svelte';
	import { formatNumber } from '#lib/utils/format';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { message, t } from '#lib/i18n';

	const TABS = [
		{ id: 'all', label: message('page.templates.tabAll') },
		{ id: 'node', label: message('page.templates.tabNode') },
		{ id: 'trigger', label: message('page.templates.tabTrigger') },
		{ id: 'agent', label: message('page.templates.tabAgent') },
		{ id: 'workflow', label: message('page.templates.tabWorkflow') },
		{ id: 'starter', label: message('page.templates.tabStarter') },
	];

	const requestedTab = parseListParams(page.url as unknown as URL).tab;
	let kind = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'all',
	);

	const isStarterTab = $derived(kind === 'starter');

	$effect(() => {
		gotoWithParams(page.url as unknown as URL, {
			tab: kind === 'all' ? '' : kind,
		});
	});

	let featuredOnly = $state(false);
	let templates = $state<Template[]>([]);
	let featuredIds = $state<Set<string>>(new Set());
	let listLoading = $state(true);
	/** Background refetch keeps cards mounted; only the first load shows the skeleton. */
	let refreshing = $state(false);
	let listError = $state<string | null>(null);

	let importOpen = $state(false);
	let importKind = $state<TemplateKind>('node');
	let importText = $state('');
	let importError = $state<string | null>(null);
	let importBusy = $state(false);

	async function reload(): Promise<void> {
		// Browse-only discovery: the unified library is the single source
		// of cards. Definitions that were never published are managed on
		// their own domain pages, never merged in here.
		const background = templates.length > 0;
		if (background) {
			refreshing = true;
		} else {
			listLoading = true;
			listError = null;
		}
		try {
			const [all, featured] = await Promise.all([
				listTemplates({ kind: 'all' }),
				listFeaturedTemplates(),
			]);
			featuredIds = new Set(featured.map((t) => t.id));
			templates = all.map((t) => ({
				...t,
				featured: t.featured || featuredIds.has(t.id),
			}));
		} catch (e) {
			const message = e instanceof Error ? e.message : t('page.templates.loadFailed');
			if (background) {
				toasts.error(t('page.templates.loadFailed'), message);
			} else {
				listError = message;
				templates = [];
			}
		} finally {
			listLoading = false;
			refreshing = false;
		}
	}

	/** Browse-only list: preview and editing live on the detail route. */
	async function openDetail(row: { id: string; kind: TemplateKind }): Promise<void> {
		await goto(resolve('/templates/[kind]/[id]', { kind: row.kind, id: row.id }));
	}

	function startCreate(): void {
		void goto(
			(resolve('/templates/[kind]/[id]', { kind: 'node', id: 'new' }) +
				'?tab=edit') as ResolvedPathname,
		);
	}

	async function runClone(row: Template): Promise<void> {
		try {
			// Every kind clones through the unified library endpoint, which
			// answers the new entry id; no per-kind branching is needed.
			const newId = await cloneTemplate(row.id, row.kind, `${row.name} (copy)`);
			void recordTemplateUsage(row.id).catch(() => undefined);
			toasts.success(t('page.templates.cloned'));
			await reload();
			await goto(resolve('/templates/[kind]/[id]', { kind: row.kind, id: newId }));
		} catch (e) {
			toasts.error(t('page.templates.cloneFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	async function runImport(): Promise<void> {
		importError = null;
		let parsed: unknown;
		try {
			parsed = JSON.parse(importText);
		} catch (e) {
			importError = e instanceof Error ? e.message : 'Invalid JSON';
			return;
		}
		if (!parsed || typeof parsed !== 'object') {
			importError = 'Import body must be a JSON object';
			return;
		}
		importBusy = true;
		try {
			const newId = await importTemplate(importKind, importText);
			toasts.success(t('page.templates.imported'));
			importOpen = false;
			importText = '';
			await reload();
			await goto(resolve('/templates/[kind]/[id]', { kind: importKind, id: newId }));
		} catch (e) {
			importError = e instanceof Error ? e.message : 'Import failed.';
		} finally {
			importBusy = false;
		}
	}

	onMount(() => {
		void reload();
		return watchDefinitionInvalidation(() => void reload());
	});

	const filtered = $derived(
		templates.filter((template) => {
			const matchesKind = kind === 'all' || template.kind === kind;
			const matchesFeatured = !featuredOnly || template.featured;
			return matchesKind && matchesFeatured;
		}),
	);

	const KIND_ICON: Record<TemplateKind, 'blocks' | 'zap' | 'sparkles' | 'workflow'> = {
		node: 'blocks',
		trigger: 'zap',
		agent: 'sparkles',
		workflow: 'workflow',
	};
</script>

<PageShell
	title={t('page.templates.title')}
	contentId="templates-panel"
	refreshing={isStarterTab ? false : refreshing}
	onrefresh={isStarterTab ? undefined : () => void reload()}
>
	{#snippet actions()}
		{#if !isStarterTab}
			<Button variant="outline" size="sm" onclick={() => (importOpen = true)}>
				<Icon name="upload" size="sm" />
				{t('page.templates.import')}
			</Button>
			<Button size="sm" onclick={startCreate}>
				<Icon name="plus" size="sm" />
				{t('page.templates.newTemplate')}
			</Button>
		{/if}
	{/snippet}

	{#snippet tabs(panelId: string)}
		<Segmented items={TABS} bind:value={kind} {panelId}>
			{#snippet trailing()}
				{#if !isStarterTab}
					<Button
						variant={featuredOnly ? 'secondary' : 'ghost'}
						size="sm"
						onclick={() => (featuredOnly = !featuredOnly)}
					>
						<Icon name="star" size="sm" />
						{t('page.templates.featured')}
					</Button>
				{/if}
			{/snippet}
		</Segmented>
	{/snippet}

	{#if isStarterTab}
		<StarterPanel />
	{:else}
		<PageState
			loading={listLoading}
			error={listError}
			errorTitle={t('page.templates.loadFailed')}
			empty={filtered.length === 0}
			emptyIcon="template"
			emptyTitle={t('page.templates.noMatch')}
			emptyDescription={t('page.templates.noMatchDesc')}
			skeleton="cards"
			onretry={() => void reload()}
		>
			<div class={LIST_GRID}>
				{#each filtered as template (template.id)}
					<Card title={template.name}>
						{#snippet actions()}
							{#if template.featured}
								<Badge variant="warning">
									<Icon name="star" size="xs" />
									{t('page.templates.featuredBadge')}
								</Badge>
							{/if}
						{/snippet}
						<p class="text-caption text-muted-foreground">
							{template.description}
						</p>
						<div class="mt-2 flex flex-wrap items-center gap-1.5">
							<Chip>
								<Icon name={KIND_ICON[template.kind]} size="xs" />
								{template.kind}
							</Chip>
							<span class="text-micro text-muted-foreground">{template.category}</span>
						</div>
						<div class="mt-2 flex flex-wrap gap-1">
							{#each template.tags as tag (tag)}
								<Badge variant="outline">{tag}</Badge>
							{/each}
						</div>
						{#snippet footer()}
							<div class="flex items-center justify-between">
								<span class="tabular-nums">
									{t('page.templates.usageCount', { count: formatNumber(template.usage) })}
								</span>
								<div class="flex items-center gap-1">
									<Button variant="ghost" size="sm" onclick={() => void runClone(template)}>
										{t('page.templates.clone')}
									</Button>
									<Button variant="ghost" size="sm" onclick={() => void openDetail(template)}>
										{t('page.templates.details')}
									</Button>
								</div>
							</div>
						{/snippet}
					</Card>
				{/each}
			</div>
		</PageState>
	{/if}
</PageShell>

<TemplateImportDialog
	bind:open={importOpen}
	bind:kind={importKind}
	bind:text={importText}
	error={importError}
	busy={importBusy}
	onimport={() => void runImport()}
	ondiscard={() => (importError = null)}
/>
