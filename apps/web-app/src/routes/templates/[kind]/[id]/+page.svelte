<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import UnsavedChangesDialog from '#lib/ui/components/UnsavedChangesDialog.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import TemplateDetailPreview from '#lib/components/domain/templates/TemplateDetailPreview.svelte';
	import TemplateCreatePanel from '#lib/components/domain/templates/TemplateCreatePanel.svelte';
	import TemplateEditSection from '#lib/components/domain/templates/TemplateEditSection.svelte';
	import DefinitionCapabilities from '#lib/components/domain/DefinitionCapabilities.svelte';
	import {
		getTemplateDetail,
		publishAgentTemplate,
		publishWorkflowTemplate,
		unpublishAgentTemplate,
		unpublishWorkflowTemplate,
		type TemplateDetail,
	} from '#lib/services/templates';
	import { getDefinitionLock, type DefinitionLock } from '#lib/services/definitions';
	import { parseDefinitionChange } from '#lib/services/list-invalidation';
	import { live } from '#lib/stores/live.svelte';
	import type { TemplateKind } from '#lib/types/models';
	import {
		TemplateEditController,
		VIEWS,
		type DetailView,
	} from '#lib/templates/template-edit-session.svelte';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';
	import Select from '#lib/ui/components/Select.svelte';
	import { listWorkflows } from '#lib/services/workflows';

	const KINDS: readonly TemplateKind[] = ['node', 'trigger', 'agent', 'workflow'];

	function isKind(raw: string): raw is TemplateKind {
		return (KINDS as readonly string[]).includes(raw);
	}

	function isView(raw: string | undefined): raw is DetailView {
		return raw !== undefined && (VIEWS as readonly string[]).includes(raw);
	}

	const routeKindParam = $derived(page.params.kind ?? '');
	const routeIdParam = $derived(page.params.id ?? '');
	const kind = $derived<TemplateKind | null>(isKind(routeKindParam) ? routeKindParam : null);
	const isNew = $derived(routeIdParam === 'new');

	let detail = $state<TemplateDetail | null>(null);
	let detailLoading = $state(true);
	let detailError = $state<string | null>(null);
	let loadedKey = $state('');
	let publishBusy = $state(false);
	let previewLock = $state<DefinitionLock | null>(null);
	let capabilitiesRefresh = $state(0);
	let remoteChanged = $state(false);

	// Deep-link target for node insertion: `?target=<workflowId>` preselects
	// the destination so the insert lands straight on its edit tab instead
	// of requiring a manual second pick in the workflow list.
	let insertTarget = $state('');
	let targetOptions = $state<Array<{ value: string; label: string }>>([]);
	let targetsLoading = $state(false);

	async function loadTargets(): Promise<void> {
		if (targetsLoading || targetOptions.length > 0) return;
		targetsLoading = true;
		try {
			const pageResult = await listWorkflows({ limit: 200 });
			targetOptions = pageResult.items.map((workflow) => ({
				value: workflow.id,
				label: `${workflow.name} · ${workflow.id.slice(0, 8)}`,
			}));
		} catch {
			targetOptions = [];
		} finally {
			targetsLoading = false;
		}
	}

	$effect(() => {
		if (controller.insertNodeType === null) return;
		const requested = (page.url as unknown as URL).searchParams.get('target') ?? '';
		if (requested && requested !== insertTarget) insertTarget = requested;
		void loadTargets();
	});

	/** Whether the workflow template is published to the library. */
	const published = $derived(detail?.template.published === true);

	const controller = new TemplateEditController({
		kind: () => kind,
		isNew: () => isNew,
		detail: () => detail,
		routeIdParam: () => routeIdParam,
		loadDetail: (activeKind, id, view) => loadDetail(activeKind, id, view),
	});

	// Leaving the route must not leave a lease behind until its TTL expires.
	onDestroy(() => controller.dispose());

	// Mirror the editing state back to the address bar so the detail view is
	// refresh-safe and shareable. Gated on the settled detail so the entry
	// URL (?tab=edit) survives until the first load applies it.
	$effect(() => {
		if (detailLoading || kind === null || (detail === null && !isNew)) return;
		const view: DetailView = !controller.editMode
			? 'preview'
			: controller.editTab === 'graph'
				? 'graph'
				: 'edit';
		void gotoWithParams(page.url as unknown as URL, {
			tab: view === 'preview' ? '' : view,
		});
	});

	// Keep the session document fresh while typing; failed parses retain
	// the last valid document so the form and canvas never clear.
	$effect(() => {
		controller.watchSessionText();
	});

	// Explicit check results only describe the validated text; any later
	// edit returns the badge and server issues to idle.
	$effect(() => {
		controller.watchValidationReset();
	});

	// Reload when the route identity changes (list navigation, clone jumps).
	// The view intent always comes from the live URL so clone and save jumps
	// land on the view their address carries.
	$effect(() => {
		const activeKind = kind;
		if (activeKind === null) {
			detailLoading = false;
			return;
		}
		const viewParam = parseListParams(page.url as unknown as URL).tab;
		const view: DetailView = isView(viewParam) ? viewParam : isNew ? 'edit' : 'preview';
		if (isNew) {
			controller.startNewTemplate(activeKind);
			detail = null;
			detailError = null;
			detailLoading = false;
			loadedKey = `${activeKind}/new`;
			return;
		}
		const key = `${activeKind}/${routeIdParam}`;
		if (key === loadedKey) return;
		loadedKey = key;
		controller.resetEditState();
		controller.templateEditStore.load([], []);
		void loadDetail(activeKind, routeIdParam, view);
	});

	async function loadDetail(activeKind: TemplateKind, id: string, view: DetailView): Promise<void> {
		detailLoading = true;
		detailError = null;
		try {
			detail = await getTemplateDetail(id, activeKind);
			if (view !== 'preview') {
				await controller.enterEdit(view === 'graph' ? 'graph' : 'json');
			} else {
				controller.exitEdit();
			}
		} catch (e) {
			detailError = e instanceof Error ? e.message : t('page.templateDetail.loadFailed');
			detail = null;
		} finally {
			detailLoading = false;
		}
	}

	onMount(() => {
		const onBeforeUnload = (event: BeforeUnloadEvent): void => {
			if (controller.editDirty()) event.preventDefault();
		};
		window.addEventListener('beforeunload', onBeforeUnload);
		let refreshTimer: ReturnType<typeof setTimeout> | null = null;
		const unsubscribeLive = live.subscribe((event) => {
			const type = event.type.trim().toUpperCase();
			if (type === 'DEFINITION_LOCK_CHANGED') {
				if (!controller.editMode) void refreshPreviewLock();
				return;
			}
			if (type !== 'DEFINITION_CHANGED') return;
			const change = parseDefinitionChange(event);
			if (kind && change.kind !== null && change.kind !== kind) return;
			if (change.definitionId !== null && change.definitionId !== routeIdParam) return;
			if (controller.editMode) {
				remoteChanged = true;
				return;
			}
			if (refreshTimer !== null) return;
			refreshTimer = setTimeout(() => {
				refreshTimer = null;
				void refreshAfterMutation();
			}, 300);
		});
		return () => {
			if (refreshTimer !== null) clearTimeout(refreshTimer);
			unsubscribeLive();
			window.removeEventListener('beforeunload', onBeforeUnload);
		};
	});

	async function refreshPreviewLock(): Promise<void> {
		const activeKind = kind;
		const id = routeIdParam;
		if (!activeKind || isNew || !id || controller.editMode) return;
		try {
			previewLock = await getDefinitionLock(activeKind, id);
		} catch {
			previewLock = null;
		}
	}

	async function refreshDetailSilently(): Promise<void> {
		const activeKind = kind;
		const id = routeIdParam;
		if (!activeKind || isNew || !id || controller.editMode) return;
		try {
			detail = await getTemplateDetail(id, activeKind);
			detailError = null;
		} catch {
			// Keep the last good detail on transient refresh failures.
		}
	}

	async function refreshAfterMutation(): Promise<void> {
		await refreshDetailSilently();
		capabilitiesRefresh += 1;
		await refreshPreviewLock();
	}

	function reloadAfterRemoteChange(): void {
		remoteChanged = false;
		controller.exitEdit();
		const activeKind = kind;
		if (activeKind) void loadDetail(activeKind, routeIdParam, 'preview');
	}

	const capabilityLock = $derived.by(() => {
		const store = controller.lockStore;
		if (store) {
			return {
				held: store.held,
				holderName: store.held ? store.displayHolder : store.lockedByOther ? store.displayHolder : '',
				error: store.refreshError ?? store.releaseError,
			};
		}
		return {
			held: false,
			holderName: previewLock?.ownerName ?? previewLock?.ownerId ?? '',
			error: null,
		};
	});

	$effect(() => {
		const editing = controller.editMode;
		const activeKind = kind;
		const id = routeIdParam;
		if (!editing && activeKind && !isNew && id) void refreshPreviewLock();
	});

	/** Publish the definition to the library or take it back out of it. The
	 * published mark belongs to the definition, so the entry is re-read
	 * afterwards to show the state that was stored. */
	async function runTogglePublish(): Promise<void> {
		const id = routeIdParam;
		if (!id || (kind !== 'workflow' && kind !== 'agent') || publishBusy) return;
		publishBusy = true;
		try {
			await controller.withTemporaryWriteGuard(async (guard) => {
				if (published) {
					if (kind === 'agent') {
						await unpublishAgentTemplate(id, guard);
					} else {
						await unpublishWorkflowTemplate(id, guard);
					}
				} else if (kind === 'agent') {
					await publishAgentTemplate(id, guard);
				} else {
					await publishWorkflowTemplate(id, guard);
				}
			});
			toasts.success(
				t(published ? 'page.templateDetail.unpublished' : 'page.templateDetail.published'),
			);
			await refreshAfterMutation();
		} catch (e) {
			toasts.error(
				t('page.templateDetail.publishFailed'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			publishBusy = false;
		}
	}

	beforeNavigate((navigation) => {
		if (navigation.willUnload) return;
		if (!controller.editDirty()) return;
		navigation.cancel();
		controller.pendingNavUrl = navigation.to?.url.toString() ?? null;
		controller.unsavedOpen = true;
	});

	const stateError = $derived(
		kind === null
			? t('page.templateDetail.unknownKindDesc', { kind: routeKindParam })
			: isNew
				? null
				: detailError,
	);

	const stateErrorTitle = $derived(
		kind === null ? t('page.templateDetail.unknownKind') : t('page.templateDetail.loadFailed'),
	);
</script>

{#snippet viewTabs(panelId: string)}
	<Segmented
		items={controller.viewItems}
		value={!controller.editMode ? 'preview' : controller.editTab === 'graph' ? 'graph' : 'edit'}
		{panelId}
		onchange={(id) => controller.requestView(id as DetailView)}
	/>
{/snippet}

<PageShell
	title={isNew
		? t('page.templates.newTemplate')
		: (detail?.template.name ?? t('page.templateDetail.titleFallback'))}
	contained={false}
	tabs={isNew ? undefined : viewTabs}
>
	{#snippet actions()}
		{#if controller.insertNodeType !== null}
			<Select
				value={insertTarget}
				options={targetOptions}
				size="sm"
				placeholder={t('common.targetWorkflowOptional')}
				class="w-56"
				onchange={(value) => (insertTarget = value)}
			/>
			<Button
				variant="outline"
				size="sm"
				onclick={() => void controller.insertIntoCanvas(insertTarget || null)}
			>
				<Icon name="blocks" size="sm" />
				{t('page.templateDetail.insertAs', { type: controller.insertNodeType })}
			</Button>
		{/if}
		{#if (kind === 'workflow' || kind === 'agent') && !isNew && detail}
			<Button
				variant="outline"
				size="sm"
				disabled={publishBusy || controller.editMode}
				onclick={() => void runTogglePublish()}
			>
				<Icon name={published ? 'archive' : 'upload'} size="sm" />
				{published ? t('page.templateDetail.unpublish') : t('page.templateDetail.publish')}
			</Button>
		{/if}
		<Button variant="ghost" size="sm" href="/templates">
			<Icon name="arrow-left" size="sm" />
			{t('page.templates.library')}
		</Button>
	{/snippet}

	<PageState
		loading={detailLoading}
		error={stateError}
		errorTitle={stateErrorTitle}
		empty={kind !== null && !isNew && !detail}
		emptyIcon="template"
		emptyTitle={t('page.templateDetail.notFound')}
		emptyDescription={t('page.templateDetail.notFoundDesc')}
		skeleton="lines"
		onretry={kind === null
			? undefined
			: () => kind && void loadDetail(kind, routeIdParam, 'preview')}
	>
		<div class="space-y-3">
			{#if controller.lockStore?.releaseError}
				<div
					class="flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-caption"
				>
					<span class="text-destructive">
						{t('page.templates.lockReleaseFailed')}: {controller.lockStore.releaseError}
					</span>
					<Button size="sm" variant="outline" onclick={() => void controller.retryLockRelease()}>
						{t('page.templates.retryLockRelease')}
					</Button>
				</div>
			{/if}
			{#if controller.lockAcquireBlocked}
				<div
					class="flex items-center justify-between gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-caption"
				>
					<span>
						{t('page.templates.editLockedDetail', { holder: controller.lockHolder })}
					</span>
					<Button size="sm" variant="outline" onclick={() => void controller.retryAcquireLock()}>
						{t('page.templates.lockRetryAcquire')}
					</Button>
				</div>
			{/if}
			{#if remoteChanged && controller.editMode}
				<div
					class="flex items-center justify-between gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-caption"
				>
					<span>{t('page.templateDetail.remoteChanged')}</span>
					<Button size="sm" variant="outline" onclick={reloadAfterRemoteChange}>
						{t('page.templateDetail.reloadRemote')}
					</Button>
				</div>
			{/if}
			{#if isNew}
				<TemplateCreatePanel {controller} />
			{:else if detail && !controller.editMode && kind}
				<TemplateDetailPreview {kind} {detail} {controller} />
			{:else if detail && kind}
				<TemplateEditSection {kind} {controller} />
			{/if}
			{#if kind && !isNew}
				<DefinitionCapabilities
					{kind}
					definitionId={routeIdParam}
					lock={capabilityLock}
					withWriteGuard={(action) => controller.withTemporaryWriteGuard(action)}
					refreshKey={capabilitiesRefresh}
					onmutated={() => void refreshAfterMutation()}
				/>
			{/if}
		</div>
	</PageState>
</PageShell>

<UnsavedChangesDialog
	bind:open={controller.unsavedOpen}
	description={t('page.templateDetail.unsavedDesc')}
	ondiscard={() => controller.discardEditsAndLeave()}
/>
