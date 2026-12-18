<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import FilterBar from '#lib/ui/components/FilterBar.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import CursorPager from '#lib/ui/components/CursorPager.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';

	import {
		listCheckpoints,
		getApprovalRequests,
		createFileCheckpoint,
	} from '#lib/services/checkpoints';
	import type { Approval, Checkpoint } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { OffsetPagedList } from '#lib/stores/paged-list.svelte';
	import { checkpoints as checkpointStore } from '#lib/stores/checkpoints.svelte';
	import { fileWorkspace } from '#lib/stores/fileWorkspace.svelte';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import type { CheckpointDomain } from '#lib/stores/checkpoints.svelte';
	import { message, t } from '#lib/i18n';

	const TABS = [
		{ id: 'chain', label: message('page.checkpoints.tabChain') },
		{ id: 'files', label: message('page.checkpoints.tabFiles') },
		{ id: 'approvals', label: message('page.checkpoints.tabApprovals') },
	];

	const initial = parseListParams(page.url as unknown as URL);

	const requestedTab = initial.tab;
	let tab = $state(
		requestedTab && TABS.some((item) => item.id === requestedTab) ? requestedTab : 'chain',
	);

	// ── chain tab ──
	let chainEntityId = $state(initial.entity ?? '');
	let chainEntityType = $state(initial.type ?? '');
	const CHECKPOINTS_PAGE = 50;
	const chainList = new OffsetPagedList<Checkpoint>({
		pageSize: CHECKPOINTS_PAGE,
		key: (checkpoint) => checkpoint.id,
		fetch: (offset, limit) =>
			listCheckpoints({
				limit,
				offset,
				entityId: chainEntityId.trim() || undefined,
				entityType: chainEntityType.trim() || undefined,
			}),
	});

	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'chain' ? '' : tab,
			entity: chainEntityId.trim(),
			type: chainEntityType.trim(),
		});
	});

	// ── approvals tab ──
	let approvals = $state<Approval[]>([]);

	let segLoading = $state(false);
	/** Background refetch in flight; content and focus stay put, unlike `loading`. */
	let segRefreshing = $state(false);
	let segError = $state<string | null>(null);
	let approvalsDirty = $state(false);
	let stopLive: (() => void) | null = null;

	const loading = $derived(tab === 'chain' ? chainList.initialLoading : segLoading);
	const refreshing = $derived(tab === 'chain' ? chainList.refreshing : segRefreshing);
	const loadError = $derived(
		tab === 'chain' ? (chainList.items.length === 0 ? chainList.error : null) : segError,
	);

	/** Drop decided rows from the local list before the refetch lands. When
	 * the removed row owned focus, move to the next control so key chains
	 * keep working while the background refetch preserves the panel. */
	function removeApprovals(ids: string[]): void {
		const active = document.activeElement as HTMLElement | null;
		const takeFocusBack =
			active == null || active === document.body || active.closest?.('#checkpoints-panel') != null;
		const decided = new Set(ids);
		approvals = approvals.filter((approval) => !decided.has(approval.id));
		if (!takeFocusBack) return;
		queueMicrotask(() => {
			document.querySelector<HTMLButtonElement>('#checkpoints-panel button')?.focus();
		});
	}

	// ── header dialog ──
	let createOpen = $state(false);

	/** Segment sources already pulled, so a tab loads once. */
	let seenApprovals = $state(false);

	onMount(() => {
		stopLive = checkpointStore.subscribeLive((domain: CheckpointDomain) => {
			// The files tab follows `filesVersion` itself inside FilesPanel.
			if (domain === 'files') return;
			if (chainList.loading || segLoading || chainList.refreshing || segRefreshing) {
				if (domain === 'approvals') approvalsDirty = true;
				return;
			}
			void reloadDomain(domain);
		});
	});

	onDestroy(() => {
		stopLive?.();
		stopLive = null;
	});

	// Load the active segment on each tab switch. `untrack` keeps list state
	// writes from re-triggering the effect while a fetch is in flight.
	$effect(() => {
		const current = tab;
		untrack(() => {
			void loadTab(current);
		});
	});

	async function loadTab(current: string): Promise<void> {
		// The files tab owns its segment inside FilesSection; it follows the
		// store version itself.
		if (current === 'files') return;
		if (current === 'chain') {
			await chainList.reload();
			if (chainList.error && chainList.items.length > 0) {
				toasts.error(t('page.checkpoints.requestFailed'), chainList.error);
			}
			return;
		}
		if (seenApprovals) return;
		seenApprovals = true;
		// Background refreshes keep rendered content and focus in place;
		// only the very first load swaps in the skeleton.
		const background = approvals.length > 0;
		if (background) {
			segRefreshing = true;
		} else {
			segLoading = true;
			segError = null;
		}
		try {
			approvals = await getApprovalRequests();
		} catch (e) {
			console.error('Failed to load checkpoints segment:', e);
			const message = e instanceof Error ? e.message : t('page.checkpoints.requestFailed');
			if (background) {
				toasts.error(t('page.checkpoints.requestFailed'), message);
			} else {
				segError = message;
			}
		} finally {
			segLoading = false;
			segRefreshing = false;
			if (approvalsDirty) {
				approvalsDirty = false;
				seenApprovals = false;
				void loadTab('approvals');
			}
		}
	}

	async function loadMoreChain(): Promise<void> {
		try {
			await chainList.loadMore();
		} catch (e) {
			toasts.error(t('page.checkpoints.requestFailed'), e instanceof Error ? e.message : undefined);
		}
	}

	/** Refresh one domain tab after a live event or local mutation. A
	 * hidden tab is only invalidated so its next visit refetches. Visible
	 * tabs background-refresh so the list and focus stay put. */
	async function reloadDomain(domain: CheckpointDomain): Promise<void> {
		if (domain === 'files') {
			// FilesPanel re-pulls through the `filesVersion` bump.
			return;
		}
		if (domain === 'chain') {
			if (tab !== 'chain') return;
			await chainList.reload();
			return;
		}
		if (tab !== 'approvals') {
			seenApprovals = false;
			return;
		}
		seenApprovals = false;
		await loadTab(tab);
	}

	async function reload(): Promise<void> {
		seenApprovals = false;
		// Bump the files domain so FilesPanel re-pulls its own segment too.
		// Chain and approvals background-refresh through `loadTab` so the
		// current list stays mounted while the refetch runs.
		checkpointStore.bump('files');
		await loadTab(tab);
	}

	async function runCreateFileCheckpoint(): Promise<void> {
		const actor = fileWorkspace.actor.trim() || 'manual';
		if (!actor) {
			toasts.error(t('page.checkpoints.enterActor'));
			return;
		}
		checkpointStore.beginAction('create');
		try {
			const created = await createFileCheckpoint(actor);
			createOpen = false;
			toasts.success(
				t('page.checkpoints.fileCheckpointCreated'),
				`${created.fileCount} files · ${created.id.slice(0, 10)}`,
			);
			checkpointStore.bump('files');
		} catch (e) {
			console.error('File checkpoint creation failed:', e);
			toasts.error(
				t('page.checkpoints.creationFailed'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			checkpointStore.endAction();
		}
	}

	function emptyCopyFor(current: string): {
		title: string;
		description: string;
	} {
		if (current === 'approvals') {
			return {
				title: t('page.checkpoints.noApprovals'),
				description: t('page.checkpoints.noApprovalsDesc'),
			};
		}
		return {
			title: t('page.checkpoints.noCheckpoints'),
			description: t('page.checkpoints.noCheckpointsDesc'),
		};
	}

	const segmentEmpty = $derived(
		tab === 'chain'
			? chainList.items.length === 0
			: tab === 'files'
				? false
				: approvals.length === 0,
	);

	const segmentCopy = $derived(emptyCopyFor(tab));

	const liveLabel = $derived(
		checkpointStore.liveState === 'open'
			? t('page.checkpoints.live')
			: checkpointStore.liveState === 'reconnecting'
				? t('page.checkpoints.reconnecting')
				: t('page.checkpoints.offline'),
	);
</script>

<PageShell
	title={t('page.checkpoints.title')}
	contentId="checkpoints-panel"
	{refreshing}
	onrefresh={() => void reload()}
>
	{#snippet actions()}
		<Badge variant={checkpointStore.liveState === 'open' ? 'success' : 'neutral'}>
			{liveLabel}
		</Badge>
		<Button
			size="sm"
			disabled={checkpointStore.busy}
			onclick={() => {
				if (!fileWorkspace.actor) fileWorkspace.setActor('manual');
				createOpen = true;
			}}
		>
			<Icon name="plus" size="sm" />
			{t('page.checkpoints.createCheckpoint')}
		</Button>
	{/snippet}

	{#snippet tabs(panelId: string)}
		<Segmented items={TABS} bind:value={tab} {panelId} />
	{/snippet}

	{#if tab === 'chain'}
		<FilterBar
			bind:query={chainEntityId}
			placeholder={t('page.checkpoints.filterEntity')}
			class="mb-3"
			onquerychange={() => void chainList.reload()}
		>
			{#snippet trailing()}
				<Input
					bind:value={chainEntityType}
					placeholder={t('page.checkpoints.filterEntityType')}
					class="w-44"
					onchange={() => void chainList.reload()}
				/>
				<span class="text-caption tabular-nums text-muted-foreground">
					{t('page.checkpoints.recordsShown', { count: chainList.items.length })}
				</span>
			{/snippet}
		</FilterBar>
	{/if}

	<PageState
		{loading}
		error={loadError}
		empty={segmentEmpty}
		emptyTitle={segmentCopy.title}
		emptyDescription={segmentCopy.description}
		skeleton="cards"
		onretry={() => void reload()}
	>
		{#if tab === 'chain'}
			{#await import('#lib/components/domain/checkpoints/ChainSection.svelte') then module}
				<module.default chain={chainList.items} />
			{/await}
		{:else if tab === 'files'}
			{#await import('#lib/components/domain/checkpoints/FilesSection.svelte') then module}
				<module.default />
			{/await}
		{:else}
			{#await import('#lib/components/domain/checkpoints/ApprovalsSection.svelte') then module}
				<module.default {approvals} onremove={removeApprovals} />
			{/await}
		{/if}
	</PageState>

	{#if tab === 'chain'}
		<CursorPager
			shown={chainList.items.length}
			hasMore={chainList.hasMore}
			loading={chainList.loadingMore}
			pageSize={CHECKPOINTS_PAGE}
			onloadmore={() => void loadMoreChain()}
			class="mt-3 surface"
		/>
	{/if}
</PageShell>

<Dialog
	bind:open={createOpen}
	title={t('page.checkpoints.createFileCheckpoint')}
	description={t('page.checkpoints.createFileCheckpointDesc')}
>
	<Input
		label={t('page.checkpoints.actor')}
		value={fileWorkspace.actor}
		oninput={(event: Event) => fileWorkspace.setActor((event.target as HTMLInputElement).value)}
		placeholder={t('common.manual')}
	/>
	{#snippet footer()}
		<Button variant="ghost" size="sm" onclick={() => (createOpen = false)}
			>{t('common.cancel')}</Button
		>
		<Button
			size="sm"
			disabled={checkpointStore.busy || !fileWorkspace.actor.trim()}
			onclick={() => void runCreateFileCheckpoint()}
		>
			{t('common.create')}
		</Button>
	{/snippet}
</Dialog>
