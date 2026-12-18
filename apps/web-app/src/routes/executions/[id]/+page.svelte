<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import ExecutionInspector from '#lib/components/domain/ExecutionInspector.svelte';
	import SessionInspector from '#lib/components/domain/SessionInspector.svelte';
	import ConversationSessionDetail from '#lib/components/domain/ConversationSessionDetail.svelte';
	import { isExecutionTab, type ExecutionTab } from '#lib/config/execution-tabs';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import {
		cancelExecution,
		getUnifiedExecutionDetail,
		pauseExecution,
		resumeExecution,
		type UnifiedExecutionDetail,
	} from '#lib/services/executions';
	import { rerunWorkflowRun } from '#lib/services/run';
	import {
		archiveExecution,
		favoriteExecution,
		getExecutionLifecycle,
		restorePreservedExecution,
		unfavoriteExecution,
		type ExecutionLifecycle,
	} from '#lib/services/retention';
	import {
		appendAgentLoopInput,
		attachAgentLoop,
		cancelAgentLoop,
		convertPendingToSteering,
		dispatchAgentLoop,
		pauseAgentLoop,
		resumeAgentLoop,
	} from '#lib/services/agent-loops';
	import type { Execution } from '#lib/types/models';
	import { toasts } from '#lib/stores/toast.svelte';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { t } from '#lib/i18n';

	let execution = $state<Execution | null>(null);
	let unified = $state<UnifiedExecutionDetail | null>(null);
	let loadError = $state<string | null>(null);
	let loading = $state(false);
	/** Background refetch keeps the inspector mounted; only the first load shows the skeleton. */
	let refreshing = $state(false);
	let controlBusy = $state(false);
	let appendText = $state('');
	let appendMode = $state<'steering' | 'followup'>('followup');
	let appendBusy = $state(false);
	let rerunning = $state(false);
	let dispatchBusy = $state(false);
	let attachBusy = $state(false);
	let dispatchPrompt = $state('');
	let attachController: AbortController | null = null;
	let lifecycle = $state<ExecutionLifecycle | null>(null);
	let lifecycleBusy = $state(false);

	const requestedTab = parseListParams(page.url as unknown as URL).tab ?? null;
	let tab = $state<ExecutionTab>(isExecutionTab(requestedTab) ? requestedTab : 'overview');

	$effect(() => {
		gotoWithParams(page.url as unknown as URL, {
			tab: tab === 'overview' ? '' : tab,
		});
	});

	async function loadLifecycle(id: string): Promise<void> {
		try {
			lifecycle = await getExecutionLifecycle(id);
		} catch {
			lifecycle = null;
		}
	}

	async function toggleFavorite(id: string): Promise<void> {
		lifecycleBusy = true;
		try {
			if (lifecycle?.state === 'preserved') {
				await unfavoriteExecution(id);
			} else {
				lifecycle = await favoriteExecution(id);
			}
			await loadLifecycle(id);
			toasts.success(t('common.saved'));
		} catch (error) {
			toasts.error(t('common.saveFailed'), error instanceof Error ? error.message : String(error));
		} finally {
			lifecycleBusy = false;
		}
	}

	async function runArchive(id: string): Promise<void> {
		lifecycleBusy = true;
		try {
			lifecycle = await archiveExecution(id);
			toasts.success(t('common.saved'));
		} catch (error) {
			toasts.error(t('common.saveFailed'), error instanceof Error ? error.message : String(error));
		} finally {
			lifecycleBusy = false;
		}
	}

	async function runRestore(id: string): Promise<void> {
		lifecycleBusy = true;
		try {
			await restorePreservedExecution(id, { replace: true });
			toasts.success(t('common.saved'));
		} catch (error) {
			toasts.error(t('common.saveFailed'), error instanceof Error ? error.message : String(error));
		} finally {
			lifecycleBusy = false;
		}
	}

	function refresh(): void {
		const id = page.params.id;
		if (id) void load(id);
	}

	async function load(id: string): Promise<void> {
		void loadLifecycle(id);
		// Control and append actions re-read after the write; keep the old
		// inspector on screen while the refetch runs.
		const background = unified !== null;
		if (background) {
			refreshing = true;
		} else {
			loadError = null;
			loading = true;
		}
		try {
			// Unified detail only: the inspector reads one cross-engine shape.
			unified = await getUnifiedExecutionDetail(id);
			const record =
				typeof unified.record === 'object' && unified.record !== null
					? (unified.record as Record<string, unknown>)
					: {};
			const completed = ['completed', 'succeeded', 'success'].includes(
				unified.status.toLowerCase(),
			);
			execution = {
				id: unified.executionId,
				workflowId: unified.definitionId ?? '',
				workflowName: unified.definitionId ?? unified.executionId,
				kind: unified.executionType,
				status: unified.status,
				startedAt: unified.startTime,
				endedAt: unified.endTime,
				durationMs: null,
				progress: completed ? 1 : 0,
				currentNode: typeof record.current_node_id === 'string' ? record.current_node_id : null,
				trigger: null,
				tasksTotal: 0,
				tasksDone: completed ? 1 : 0,
				failedNodes: 0,
				memoryPeakBytes: null,
				version: unified.version,
				error: unified.error,
			};
		} catch (e) {
			const message = e instanceof Error ? e.message : t('page.executionDetail.errorTitle');
			if (background) {
				toasts.error(t('page.executionDetail.errorTitle'), message);
			} else {
				loadError = message;
				execution = null;
				unified = null;
			}
		} finally {
			loading = false;
			refreshing = false;
		}
	}

	// Each engine exposes its own pause/resume/cancel endpoints; pick per kind.
	// Chat sessions are terminal transcripts with no live controls.
	function controlsFor(kind: UnifiedExecutionDetail['executionType']): {
		pause: (id: string) => Promise<void>;
		resume: (id: string) => Promise<void>;
		cancel: (id: string) => Promise<void>;
	} | null {
		if (kind === 'agent') {
			return {
				pause: pauseAgentLoop,
				resume: resumeAgentLoop,
				cancel: cancelAgentLoop,
			};
		}
		if (kind === 'workflow') {
			return {
				pause: pauseExecution,
				resume: resumeExecution,
				cancel: cancelExecution,
			};
		}
		return null;
	}

	async function runControl(label: string, action: (id: string) => Promise<void>): Promise<void> {
		const id = page.params.id;
		if (!id) return;
		controlBusy = true;
		try {
			await action(id);
			toasts.success(t('page.executionDetail.done', { label }));
			await load(id);
		} catch (e) {
			toasts.error(
				t('page.executionDetail.failed', { label }),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			controlBusy = false;
		}
	}

	async function runAppend(): Promise<void> {
		const id = page.params.id;
		if (!id || !appendText.trim()) return;
		appendBusy = true;
		try {
			await appendAgentLoopInput(id, appendText.trim(), appendMode);
			toasts.success(t('page.executionDetail.done', { label: t('page.executions.labelAppend') }));
			appendText = '';
			await load(id);
		} catch (e) {
			toasts.error(
				t('page.executionDetail.failed', { label: t('page.executions.labelAppend') }),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			appendBusy = false;
		}
	}

	async function runConvertPending(): Promise<void> {
		const id = page.params.id;
		if (!id) return;
		controlBusy = true;
		try {
			await convertPendingToSteering(id);
			toasts.success(t('page.executionDetail.done', { label: t('page.executions.labelConvert') }));
			await load(id);
		} catch (e) {
			toasts.error(
				t('page.executionDetail.failed', { label: t('page.executions.labelConvert') }),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			controlBusy = false;
		}
	}

	onMount(() => {
		const id = page.params.id;
		if (!id) return;
		void load(id);
	});

	onDestroy(() => attachController?.abort());

	/** Dispatch a new detached run of this agent loop with the given prompt. */
	async function runDispatch(loopId: string): Promise<void> {
		if (dispatchBusy || !dispatchPrompt.trim()) return;
		dispatchBusy = true;
		try {
			const result = await dispatchAgentLoop(loopId, {
				model:
					unified?.record && typeof unified.record === 'object' && 'profile_id' in unified.record
						? String((unified.record as { profile_id?: unknown }).profile_id ?? 'default')
						: 'default',
				message: dispatchPrompt.trim(),
			});
			toasts.success(
				t('page.executionDetail.dispatchDone', { id: result.executionId.slice(0, 12) }),
			);
			dispatchPrompt = '';
		} catch (e) {
			toasts.error(
				t('page.executionDetail.dispatchFailed', {
					message: e instanceof Error ? e.message : String(e),
				}),
			);
		} finally {
			dispatchBusy = false;
		}
	}

	/** Reattach to this detached execution and follow events to terminal. */
	async function runAttach(executionId: string): Promise<void> {
		if (attachBusy) return;
		attachController?.abort();
		attachController = new AbortController();
		attachBusy = true;
		let seen = 0;
		try {
			await attachAgentLoop(
				executionId,
				{
					onFrame: () => {
						seen += 1;
					},
					onTerminal: () => {
						toasts.success(t('page.executionDetail.attachDone', { count: String(seen) }));
						void load(executionId);
					},
					onError: (failure) => {
						toasts.error(t('page.executionDetail.attachFailed', { message: failure.message }));
					},
				},
				attachController.signal,
			);
		} catch (e) {
			toasts.error(
				t('page.executionDetail.attachFailed', {
					message: e instanceof Error ? e.message : String(e),
				}),
			);
		} finally {
			attachBusy = false;
		}
	}

	async function copyExecutionId(id: string): Promise<void> {
		try {
			await navigator.clipboard.writeText(id);
			toasts.success(t('common.copied'), id.slice(0, 12));
		} catch {
			toasts.error(t('page.executionDetail.copyFailed'));
		}
	}

	async function rerunCurrent(id: string): Promise<void> {
		if (rerunning) return;
		rerunning = true;
		try {
			const nextId = await rerunWorkflowRun(id);
			toasts.success(t('domain.runs.rerunStarted'), nextId);
			await goto(resolve('/executions/[id]', { id: nextId }));
		} catch (e) {
			toasts.error(t('domain.runs.rerunFailed'), e instanceof Error ? e.message : undefined);
		} finally {
			rerunning = false;
		}
	}

	$effect(() => {
		const id = page.params.id;
		if (!id) return;
		if (unified && unified.executionId === id) return;
		void load(id);
	});
</script>

<PageShell
	title={execution?.workflowName ?? t('page.executionDetail.titleFallback')}
	contained={false}
	{refreshing}
	onrefresh={refresh}
	contentClass="overflow-hidden"
>
	{#snippet meta()}
		{#if execution && unified}
			<StatusBadge status={execution.status} size="sm" />
			<Badge variant="outline">{unified.executionType}</Badge>
			{#if unified.version}
				<Badge variant="outline">v{unified.version}</Badge>
			{/if}
			<span class="font-mono text-caption text-muted-foreground">{execution.id}</span>
			{#if unified.rerunOf}
				<a
					class="font-mono text-caption text-muted-foreground underline-offset-2 hover:underline"
					href={resolve('/executions/[id]', { id: unified.rerunOf })}
					title={t('page.executionDetail.rerunSourceTitle')}
				>
					{t('domain.executionCard.rerunOfLabel', { id: unified.rerunOf.slice(0, 8) })}
				</a>
			{/if}
			{#if unified.debug}
				<Badge variant="outline">{t('domain.executionCard.debugLabel')}</Badge>
			{/if}
			{#if unified.parentExecutionId}
				<a
					class="font-mono text-caption text-muted-foreground underline-offset-2 hover:underline"
					href={resolve('/executions/[id]', { id: unified.parentExecutionId })}
					title={t('page.executionDetail.parentRunTitle')}
				>
					{t('domain.executionCard.childOfLabel', { id: unified.parentExecutionId.slice(0, 8) })}
				</a>
			{/if}
		{/if}
	{/snippet}
	{#snippet actions()}
		{@const controls = unified ? controlsFor(unified.executionType) : null}
		{@const currentId = page.params.id}
		{#if controls}
			<IconButton
				icon="pause"
				label={t('page.executionDetail.pause')}
				disabled={controlBusy}
				onclick={() => void runControl(t('page.executionDetail.pause'), controls.pause)}
			/>
			<IconButton
				icon="play"
				label={t('page.executionDetail.resume')}
				disabled={controlBusy}
				onclick={() => void runControl(t('page.executionDetail.resume'), controls.resume)}
			/>
			<ConfirmButton
				label={t('page.executionDetail.cancel')}
				confirmLabel={t('page.executionDetail.cancelArmed')}
				cancelLabel={t('page.executionDetail.keep')}
				icon="square"
				disabled={controlBusy}
				onconfirm={() => void runControl(t('page.executionDetail.cancel'), controls.cancel)}
			/>
		{/if}
		{#if unified && currentId}
			{#if unified.executionType === 'workflow'}
				<IconButton
					icon="refresh"
					label={t('domain.runs.rerun')}
					disabled={rerunning}
					onclick={() => void rerunCurrent(currentId)}
				/>
			{:else}
				<IconButton
					icon="refresh"
					label={unified.executionType === 'agent'
						? t('page.executionDetail.rerunUnsupportedAgent')
						: t('page.executionDetail.rerunUnsupportedChat')}
					disabled
					onclick={() => {}}
				/>
			{/if}
		{/if}
		{#if lifecycle?.state === 'preserved'}
			<Badge variant="outline">{t('page.executionDetail.lifecyclePreserved')}</Badge>
		{:else if lifecycle?.state === 'archived'}
			<Badge variant="outline">{t('page.executionDetail.lifecycleArchived')}</Badge>
		{/if}
		{#if currentId}
			<Button
				size="sm"
				variant="outline"
				disabled={lifecycleBusy}
				onclick={() => void toggleFavorite(currentId)}
			>
				{t(
					lifecycle?.state === 'preserved'
						? 'page.executionDetail.unfavorite'
						: 'page.executionDetail.favorite',
				)}
			</Button>
			{#if lifecycle?.state === 'preserved' || lifecycle?.state === 'archived'}
				<Button
					size="sm"
					variant="outline"
					disabled={lifecycleBusy}
					onclick={() => void runRestore(currentId)}
				>
					{t('page.executionDetail.restorePreserved')}
				</Button>
			{/if}
			{#if lifecycle?.state !== 'preserved' && lifecycle?.state !== 'archived'}
				<ConfirmButton
					label={t('page.executionDetail.archive')}
					confirmLabel={t('page.executionDetail.archiveArmed')}
					cancelLabel={t('page.executionDetail.keep')}
					disabled={lifecycleBusy}
					onconfirm={() => void runArchive(currentId)}
				/>
			{/if}
			<IconButton
				icon="copy"
				label={t('common.copy')}
				onclick={() => void copyExecutionId(currentId)}
			/>
		{/if}
		{#if unified?.executionType === 'workflow' && currentId && unified.definitionId}
			<Button
				variant="outline"
				size="sm"
				href={`/templates/workflow/${encodeURIComponent(unified.definitionId.replace(/^workflow:/, ''))}?tab=graph`}
				title={t('page.executionDetail.openDefinitionGraph')}
			>
				<Icon name="workflow" size="sm" />
				{t('page.executionDetail.viewOnGraph')}
			</Button>
		{/if}
		<Button variant="outline" size="sm" href="/executions">
			<Icon name="arrow-left" size="sm" />
			{t('page.executionDetail.backToWorkbench')}
		</Button>
	{/snippet}

	{#snippet toolbar()}
		{#if unified && unified.executionType === 'agent'}
			<div class="flex flex-wrap items-center gap-2">
				<Select
					bind:value={appendMode}
					size="sm"
					class="w-32"
					aria-label={t('page.executionDetail.appendModeLabel')}
					options={[
						{ value: 'followup', label: t('domain.agentLoops.modeFollowup') },
						{ value: 'steering', label: t('domain.agentLoops.modeSteering') },
					]}
				/>
				<Input
					size="sm"
					class="min-w-48 flex-1"
					bind:value={appendText}
					placeholder={t('common.appendInput')}
				/>
				<Button
					size="sm"
					disabled={appendBusy || !appendText.trim()}
					onclick={() => void runAppend()}
				>
					{t('page.executionDetail.appendAction')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={controlBusy}
					onclick={() => void runConvertPending()}
				>
					{t('page.executionDetail.convertAction')}
				</Button>
			</div>
			<div class="mt-2 flex flex-wrap items-center gap-2">
				<Input
					size="sm"
					class="min-w-48 flex-1"
					bind:value={dispatchPrompt}
					placeholder={t('page.executionDetail.attachPrompt')}
					aria-label={t('page.executionDetail.attachPrompt')}
				/>
				<Button
					size="sm"
					variant="outline"
					disabled={dispatchBusy || !dispatchPrompt.trim() || !unified.definitionId}
					onclick={() => unified?.definitionId && void runDispatch(unified.definitionId)}
				>
					{t('page.executionDetail.dispatch')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={attachBusy}
					onclick={() => page.params.id && void runAttach(page.params.id)}
				>
					{t('page.executionDetail.attach')}
				</Button>
			</div>
		{/if}
	{/snippet}

	<PageState
		{loading}
		error={loadError}
		errorTitle={t('page.executionDetail.errorTitle')}
		empty={!execution && !unified}
		emptyTitle={t('page.executionDetail.notFound')}
		emptyDescription={t('page.executionDetail.notFoundDesc')}
		onretry={refresh}
		class="h-full"
	>
		<div class="h-full overflow-hidden surface">
			{#if unified && unified.executionType === 'agent'}
				<SessionInspector sessionId={unified.executionId} />
			{:else if unified && unified.executionType === 'chat'}
				<ConversationSessionDetail sessionId={unified.executionId} shape={unified.shape} />
			{:else if execution}
				<ExecutionInspector {execution} bind:tab onrefresh={refresh} />
			{/if}
		</div>
	</PageState>
</PageShell>
