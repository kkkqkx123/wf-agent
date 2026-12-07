<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import {
		appendWorkflowNestedAgentLoopInput,
		convertWorkflowNestedAgentLoopPending,
		listWorkflowNestedAgentLoops,
		setWorkflowNestedAgentLoopAppendMode,
		type WorkflowNestedAgentLoop,
		type WorkflowNestedAppendMode,
	} from '#lib/services/agent-loops';
	import { watchExecutionActivity } from '#lib/services/inspector-activity';
	import { toasts } from '#lib/stores/toast.svelte';
	import type { StreamState } from '#lib/api/sse';
	import { SvelteMap } from 'svelte/reactivity';
	import { t } from '#lib/i18n';

	interface Props {
		executionId: string;
		live: boolean;
	}

	let { executionId, live }: Props = $props();

	/** Live refresh coalescing window; mirrors the inspector beat. */
	const REFRESH_DEBOUNCE_MS = 2000;
	/** Fallback poll while the run is live, in case the event stream stalls. */
	const POLL_MS = 15000;

	let loops = $state<WorkflowNestedAgentLoop[]>([]);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let seen = $state('');
	let streamState = $state<StreamState>('closed');
	let lastRefresh = 0;

	// Per-node composer state. Drafts are local-only: they live here, never
	// on the server, and a failed send keeps them untouched.
	let drafts = new SvelteMap<string, string>();
	let modes = new SvelteMap<string, WorkflowNestedAppendMode>();
	let busy = new SvelteMap<string, boolean>();
	let rowErrors = new SvelteMap<string, string | null>();

	function modeOf(loop: WorkflowNestedAgentLoop): WorkflowNestedAppendMode {
		const saved = modes.get(loop.nodeId);
		if (saved) return saved;
		return loop.appendMode === 'steering' ? 'steering' : 'followup';
	}

	async function load(id: string): Promise<void> {
		loadError = null;
		loading = true;
		try {
			loops = await listWorkflowNestedAgentLoops(id);
		} catch (e) {
			seen = '';
			loops = [];
			loadError = e instanceof Error ? e.message : 'Nested agent loops failed to load.';
		} finally {
			loading = false;
		}
	}

	/**
	 * Background refresh of counts and modes. It never clears the last good
	 * snapshot or the local drafts: a failed poll simply keeps what is on
	 * screen, and the error surfaces on the next manual reload.
	 */
	async function refresh(id: string): Promise<void> {
		try {
			loops = await listWorkflowNestedAgentLoops(id);
			if (seen === id) loadError = null;
		} catch {
			// Keep the rendered snapshot and drafts; manual retry reports.
		}
	}

	function scheduleRefresh(id: string): void {
		const now = Date.now();
		if (now - lastRefresh < REFRESH_DEBOUNCE_MS) return;
		lastRefresh = now;
		void refresh(id);
	}

	async function runAppend(loop: WorkflowNestedAgentLoop): Promise<void> {
		const nodeId = loop.nodeId;
		const text = (drafts.get(nodeId) ?? '').trim();
		if (!text || busy.get(nodeId)) return;
		busy.set(nodeId, true);
		rowErrors.set(nodeId, null);
		try {
			await appendWorkflowNestedAgentLoopInput(executionId, nodeId, text, modeOf(loop), 'web');
			drafts.set(nodeId, '');
			toasts.success(t('domain.agentLoops.inputAppended'), nodeId);
			await refresh(executionId);
		} catch (e) {
			const reason = e instanceof Error ? e.message : t('domain.agentLoops.appendFailed');
			// Local-only mark: the draft stays, and nothing claims the
			// server buffered it.
			rowErrors.set(nodeId, t('domain.agentLoops.sendFailedDraftKept', { reason }));
			toasts.error(t('domain.agentLoops.appendFailed'), reason);
		} finally {
			busy.set(nodeId, false);
		}
	}

	async function runSetMode(loop: WorkflowNestedAgentLoop): Promise<void> {
		const nodeId = loop.nodeId;
		if (busy.get(nodeId)) return;
		busy.set(nodeId, true);
		rowErrors.set(nodeId, null);
		try {
			await setWorkflowNestedAgentLoopAppendMode(executionId, nodeId, modeOf(loop));
			toasts.success(
				t('domain.agentLoops.modeUpdated'),
				t('domain.agentLoops.modeUpdatedDetail', { node: nodeId, mode: modeOf(loop) }),
			);
			await refresh(executionId);
		} catch (e) {
			const reason = e instanceof Error ? e.message : t('domain.agentLoops.modeUpdateFailed');
			rowErrors.set(nodeId, t('domain.agentLoops.modeUpdateFailedDetail', { reason }));
			toasts.error(t('domain.agentLoops.modeUpdateFailed'), reason);
		} finally {
			busy.set(nodeId, false);
		}
	}

	async function runConvert(loop: WorkflowNestedAgentLoop): Promise<void> {
		const nodeId = loop.nodeId;
		if (busy.get(nodeId)) return;
		busy.set(nodeId, true);
		rowErrors.set(nodeId, null);
		try {
			await convertWorkflowNestedAgentLoopPending(executionId, nodeId);
			toasts.success(t('domain.agentLoops.pendingConverted'), nodeId);
			await refresh(executionId);
		} catch (e) {
			const reason = e instanceof Error ? e.message : t('domain.agentLoops.convertFailed');
			rowErrors.set(nodeId, t('domain.agentLoops.convertFailedDetail', { reason }));
			toasts.error(t('domain.agentLoops.convertFailed'), reason);
		} finally {
			busy.set(nodeId, false);
		}
	}

	$effect(() => {
		const id = executionId;
		if (!id || seen === id) return;
		seen = id;
		void load(id);
	});

	// Live runs follow the shared execution event stream (debounced) plus a
	// slow poll fallback; settled runs load once and stay static.
	$effect(() => {
		const id = executionId;
		if (!id || !live) return;
		const stop = watchExecutionActivity(id, {
			onEvent: () => scheduleRefresh(id),
			onTerminal: () => void refresh(id),
			onState: (state) => (streamState = state),
		});
		const timer = window.setInterval(() => void refresh(id), POLL_MS);
		return () => {
			stop();
			window.clearInterval(timer);
		};
	});
</script>

<Card title={t('domain.agentLoops.title')} description={t('domain.agentLoops.description')}>
	{#snippet actions()}
		{#if live}
			<span class="text-micro text-muted-foreground">
				{streamState === 'open' ? t('domain.agentLoops.liveState') : streamState}
			</span>
		{/if}
		<IconButton
			icon="refresh"
			label={t('domain.agentLoops.reloadNested')}
			disabled={loading}
			onclick={() => void load(executionId)}
		/>
	{/snippet}

	{#if loading && loops.length === 0}
		<p class="text-caption text-muted-foreground">{t('domain.agentLoops.loadingText')}</p>
	{:else if loadError && loops.length === 0}
		<div class="flex flex-wrap items-center gap-2">
			<p class="text-caption text-destructive">{loadError}</p>
			<Button size="sm" variant="outline" onclick={() => void load(executionId)}
				>{t('common.retry')}</Button
			>
		</div>
	{:else if loops.length === 0}
		<p class="text-caption text-muted-foreground">{t('domain.agentLoops.emptyText')}</p>
	{:else}
		<ul class="space-y-3">
			{#each loops as loop (loop.nodeId)}
				{@const nodeId = loop.nodeId}
				{@const rowBusy = busy.get(nodeId) === true}
				{@const draft = drafts.get(nodeId) ?? ''}
				{@const rowError = rowErrors.get(nodeId) ?? null}
				<li class="border-b border-border/60 pb-3 last:border-0 last:pb-0">
					<div class="flex flex-wrap items-center gap-2">
						<span class="font-mono text-caption text-foreground">{nodeId}</span>
						<StatusBadge status={loop.status} size="sm" />
						{#if loop.live}
							<Badge variant="running">{t('domain.agentLoops.liveBadge')}</Badge>
						{:else}
							<Badge variant="neutral">{t('domain.agentLoops.idleBadge')}</Badge>
						{/if}
						<Badge variant="outline">{modeOf(loop)}</Badge>
						<span class="ml-auto text-micro tabular-nums text-muted-foreground">
							{t('domain.agentLoops.bufferedLine', {
								steering: loop.steeringPending,
								followup: loop.followupPending,
							})}
						</span>
					</div>
					<div class="mt-2 flex flex-wrap items-center gap-2">
						<Select
							value={modeOf(loop)}
							size="sm"
							class="w-32"
							aria-label={t('domain.agentLoops.appendModeLabel', { node: nodeId })}
							options={[
								{ value: 'followup', label: t('domain.agentLoops.modeFollowup') },
								{ value: 'steering', label: t('domain.agentLoops.modeSteering') },
							]}
							onchange={(next) => modes.set(nodeId, next as WorkflowNestedAppendMode)}
						/>
						<Button
							size="sm"
							variant="outline"
							disabled={rowBusy}
							onclick={() => void runSetMode(loop)}
						>
							{t('domain.agentLoops.setDefault')}
						</Button>
						<Button
							size="sm"
							variant="outline"
							disabled={rowBusy || loop.followupPending === 0}
							title={loop.followupPending === 0
								? t('domain.agentLoops.convertTitleEmpty')
								: t('domain.agentLoops.convertTitleReady')}
							onclick={() => void runConvert(loop)}
						>
							{t('domain.agentLoops.convertPending')}
						</Button>
					</div>
					<div class="mt-2 flex items-center gap-2">
						<Input
							size="sm"
							class="min-w-0 flex-1"
							placeholder={t('common.appendInputForNode', { node: nodeId })}
							aria-label={t('common.appendInputForNode', { node: nodeId })}
							value={draft}
							oninput={(event) => drafts.set(nodeId, event.currentTarget.value)}
							onkeydown={(event) => {
								if (event.key === 'Enter' && !event.shiftKey) {
									event.preventDefault();
									void runAppend(loop);
								}
							}}
						/>
						<Button
							size="sm"
							disabled={rowBusy || !draft.trim()}
							onclick={() => void runAppend(loop)}
						>
							{rowBusy ? t('domain.agentLoops.sending') : t('domain.agentLoops.append')}
						</Button>
					</div>
					{#if draft.trim()}
						<p class="mt-1 text-micro text-muted-foreground">
							{t('domain.agentLoops.draftHint')}
						</p>
					{/if}
					{#if rowError}
						<p class="mt-1 text-micro text-destructive">{rowError}</p>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</Card>
