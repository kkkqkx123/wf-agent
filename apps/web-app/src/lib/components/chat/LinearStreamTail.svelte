<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ReasoningBlock from '#lib/components/chat/ReasoningBlock.svelte';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import ToolCallCard from '#lib/components/domain/ToolCallCard.svelte';
	import BackgroundTasksBar from '#lib/components/domain/BackgroundTasksBar.svelte';
	import ToolCallGroup from '#lib/components/domain/ToolCallGroup.svelte';
	import { streamFor } from '#lib/stores/stream-run.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { NEW_SESSION } from '#lib/stores/sessions.svelte';
	import { formatDuration, formatNumber } from '#lib/utils/format';
	import { t } from '#lib/i18n';
	import type { ToolCallEntry } from '#lib/types/models';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	/** Live tail of a linear turn: reasoning, tool activity, the answer in
	 * progress and the terminal states of the run it belongs to. */
	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const run = $derived(streamFor(controller.selectedId ?? NEW_SESSION));
	const showLive = $derived(controller.showLive);
	const liveGroups = $derived(controller.liveGroups);
	const groupTools = $derived(controller.groupTools);
	const recapNote = $derived(controller.recapNote);
	const runPhase = $derived(controller.runPhase);

	/** Status label for the running turn, driven by the unified phase so the
	 * connecting, tool, interaction and streaming states read differently. */
	const runningLabel = $derived.by(() => {
		switch (runPhase) {
			case 'connecting':
				return t('chat.chatTranscript.connecting');
			case 'tool-running':
				return t('chat.chatTranscript.runningTool');
			case 'awaiting-interaction':
				return t('chat.chatTranscript.awaitingInteraction');
			default:
				return run.iteration !== null
					? t('chat.chatTranscript.runningIteration', { count: run.iteration })
					: t('chat.chatTranscript.running');
		}
	});
</script>

{#if showLive}
	<BackgroundTasksBar />
	{#if preferences.reasoningVisible && run.reasoning}
		<ReasoningBlock content={run.reasoning} streaming={run.active} />
	{/if}
	{#snippet liveMember(entry: ToolCallEntry)}
		<div
			id={`live-tool-${entry.id}`}
			role="button"
			tabindex={0}
			aria-label={t('chat.chatTranscript.locateTool', { name: entry.name })}
			onclick={() => controller.focusNodeFromTool(entry.id, entry.name)}
			onkeydown={(event) => {
				if (event.key === 'Enter' || event.key === ' ') {
					event.preventDefault();
					controller.focusNodeFromTool(entry.id, entry.name);
				}
			}}
			class={controller.focusedToolId === entry.id
				? 'cursor-pointer rounded-lg ring-2 ring-warning'
				: 'cursor-pointer rounded-lg'}
		>
			<ToolCallCard {entry} subagents={run.subAgentsOf(entry.id)} />
		</div>
	{/snippet}
	{#if groupTools}
		{#each liveGroups as group (group.key)}
			{#if group.kind === 'single'}
				{#each group.members as entry (entry.id)}
					{@render liveMember(entry)}
				{/each}
			{:else}
				<ToolCallGroup
					{group}
					open={controller.openGroups.has(group.key)}
					ontoggle={() => controller.toggleGroup(group.key)}
					member={liveMember}
				/>
			{/if}
		{/each}
	{:else}
		{#each run.tools as tool (tool.id)}
			{@render liveMember(controller.toLiveEntry(tool))}
		{/each}
	{/if}
	{#if run.answer}
		<article class="flex gap-2.5">
			<div
				class="mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-border bg-muted text-muted-foreground"
			>
				<Icon name="sparkles" size={13} />
			</div>
			<div
				class="min-w-0 max-w-[min(46rem,88%)] rounded-lg border border-border bg-card px-3 py-2 text-card-foreground"
			>
				{#if run.executionType}
					<p
						class="mb-1 flex items-center gap-1.5 text-micro uppercase tracking-wide text-muted-foreground"
					>
						<span>{run.executionType}</span>
						{#if run.model}
							<span aria-hidden="true">·</span>
							<span class="truncate normal-case">{run.model}</span>
						{/if}
					</p>
				{/if}
				<StreamMarkdown content={run.answer} done={!run.active} />
				{#if run.usage}
					<p
						class="mt-1.5 border-t border-border/60 pt-1 text-micro tabular-nums text-muted-foreground"
					>
						{t('chat.chatTranscript.promptTokens', {
							count: formatNumber(run.usage.promptTokens),
						})}
						·
						{t('chat.chatTranscript.completionTokens', {
							count: formatNumber(run.usage.completionTokens),
						})}
						{#if run.usage.cost !== null}
							· ${run.usage.cost.toFixed(4)}
						{/if}
					</p>
				{/if}
			</div>
		</article>
	{/if}
	{#if run.error}
		<div
			role="status"
			class="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-caption text-destructive"
		>
			{run.error}
			{#if run.retryAfterMs !== null}
				<span class="mt-1 block text-muted-foreground">
					{t('chat.chatTranscript.rateLimited', {
						duration: formatDuration(run.retryAfterMs),
					})}
				</span>
			{/if}
		</div>
	{:else if run.cancelled}
		<p role="status" class="text-caption text-muted-foreground">
			{t('chat.chatTranscript.runStopped')}
		</p>
	{:else if run.done}
		<p role="status" class="sr-only">
			{t('chat.chatTranscript.runCompleted')}
		</p>
	{/if}
	{#if run.active}
		<div class="flex items-center gap-2">
			<p class="flex items-center gap-2 text-caption text-muted-foreground">
				<Icon name="loader" size={13} class="animate-spin" />
				{runningLabel}
			</p>
			<Button variant="outline" size="sm" onclick={() => controller.stop()}>
				<Icon name="square" size={12} />
				{t('chat.chatTranscript.stop')}
			</Button>
		</div>
	{/if}
	{#if recapNote}
		<p class="text-caption text-muted-foreground" role="note">
			<span aria-hidden="true">※ recap: </span>{recapNote}
		</p>
	{/if}
{/if}
