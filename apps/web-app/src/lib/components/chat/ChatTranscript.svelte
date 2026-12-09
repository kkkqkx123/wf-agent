<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import MessageBubble from '#lib/components/domain/MessageBubble.svelte';
	import ReasoningBlock from '#lib/components/chat/ReasoningBlock.svelte';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import ToolCallCard from '#lib/components/domain/ToolCallCard.svelte';
	import BackgroundTasksBar from '#lib/components/domain/BackgroundTasksBar.svelte';
	import ToolCallGroup from '#lib/components/domain/ToolCallGroup.svelte';
	import TranscriptScroller from '#lib/components/chat/TranscriptScroller.svelte';
	import InteractionPrompt from '#lib/components/chat/InteractionPrompt.svelte';
	import ChatWelcome from '#lib/components/chat/ChatWelcome.svelte';
	import { isTranscriptAnchor } from '#lib/chat/transcript-anchors';
	import { streamFor } from '#lib/stores/stream-run.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { NEW_SESSION } from '#lib/stores/sessions.svelte';
	import { formatDuration, formatNumber } from '#lib/utils/format';
	import { t } from '#lib/i18n';
	import { describeAnchorPosition } from '#lib/chat/anchors';
	import type { LoopMessage, ToolCallEntry } from '#lib/types/models';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const run = $derived(streamFor(controller.selectedId ?? 'new'));

	const bubbles = $derived(controller.branchView.messages);
	const selectedId = $derived(controller.selectedId);
	const showLive = $derived(controller.showLive);
	const showTranscript = $derived(controller.showTranscript);
	const liveGroups = $derived(controller.liveGroups);
	const groupTools = $derived(controller.groupTools);
	const recapNote = $derived(controller.recapNote);
	const runPhase = $derived(controller.runPhase);

	/** Status label for the running turn, driven by the unified phase so the
	 * connecting, tool, interaction and streaming states read differently. */
	let anchorText = $state('');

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

{#if showTranscript}
	{#if controller.viewKind === 'tree' && (controller.tree.snapshot?.last_path_dropped ?? 0) > 0}
		<div class="mx-auto max-w-3xl px-4 pt-2 text-micro text-muted-foreground">
			{t('chat.chatTranscript.contextHidden', {
				count: controller.tree.snapshot?.last_path_dropped ?? 0,
			})}
		</div>
	{:else if controller.viewKind !== 'tree' && controller.contextHidden > 0}
		<div class="mx-auto max-w-3xl px-4 pt-2 text-micro text-muted-foreground">
			{t('chat.chatTranscript.contextHidden', { count: controller.contextHidden })}
		</div>
	{/if}
	{#if controller.anchors.length > 0}
		<div class="mx-auto max-w-3xl px-4 pt-2 text-micro text-muted-foreground">
			<details>
				<summary class="cursor-pointer underline-offset-2 hover:underline">
					{t('chat.anchors.title')} ({controller.anchors.length})
				</summary>
				<ul class="mt-1 flex flex-col gap-1">
					{#each controller.anchors as anchor (anchor.id)}
						<li
							class="flex items-start gap-2 rounded-md border border-border/60 bg-card px-2 py-1 text-card-foreground"
						>
							<span class="min-w-0 flex-1">
								<span class="font-mono">{describeAnchorPosition(anchor)}</span>
								<span aria-hidden="true"> · </span>
								<span>{anchor.summary}</span>
							</span>
							<button
								type="button"
								class="shrink-0 underline-offset-2 hover:underline"
								onclick={() => controller.deleteAnchor(anchor.id)}
								aria-label={t('chat.anchors.remove')}
							>
								{t('chat.anchors.remove')}
							</button>
						</li>
					{/each}
				</ul>
			</details>
		</div>
	{/if}
	<TranscriptScroller
		items={bubbles}
		itemKey={(message: LoopMessage) => message.id}
		isAnchor={isTranscriptAnchor}
		activity={controller.activity}
		resetKey={selectedId ?? NEW_SESSION}
		contentClass="mx-auto max-w-3xl px-4 py-4"
		class="min-h-0 flex-1"
	>
		{#snippet renderItem(message: LoopMessage)}
			{@const linearAnchor = controller.anchorByEndMessage.get(message.id)}
			{@const treeTarget = controller.treeMessageTarget.get(message.id)}
			{@const treeAnchor = treeTarget
				? controller.treeAnchorByNode.get(treeTarget.nodeId)
				: undefined}
			{@const shownAnchor =
				linearAnchor ?? (treeAnchor && treeTarget?.role === 'reply' ? treeAnchor : undefined)}
			<MessageBubble
				{message}
				onretry={() => controller.retryLast()}
				oncontinue={() => controller.sendPrompt('Continue')}
				onfeedback={(kind) => controller.recordFeedback(kind)}
			/>
			{#if shownAnchor}
				<div
					class="mb-1 ml-8 flex items-start gap-2 rounded-md border border-border/60 bg-muted px-2 py-1 text-micro text-muted-foreground"
				>
					<span class="min-w-0 flex-1 truncate">{shownAnchor.summary}</span>
					<button
						type="button"
						class="shrink-0 underline-offset-2 hover:underline"
						onclick={() => controller.deleteAnchor(shownAnchor.id)}
					>
						{t('chat.anchors.remove')}
					</button>
				</div>
			{:else if controller.selectedId && !run.active}
				{#if controller.anchorDraftFor === message.id}
					<div class="mb-1 ml-8 flex flex-col gap-1.5">
						<textarea
							class="min-h-16 w-full rounded-md border border-border bg-card px-2 py-1 text-caption text-card-foreground"
							placeholder={t('chat.anchors.summaryPlaceholder')}
							bind:value={anchorText}></textarea>
						<div class="flex gap-2">
							<Button
								variant="outline"
								size="sm"
								onclick={() => controller.createAnchorToMessage(message.id, anchorText)}
							>
								{t('chat.anchors.save')}
							</Button>
							<Button variant="ghost" size="sm" onclick={() => (controller.anchorDraftFor = null)}>
								{t('chat.anchors.cancel')}
							</Button>
						</div>
					</div>
				{:else}
					<button
						type="button"
						class="mb-1 ml-8 text-micro text-muted-foreground underline-offset-2 hover:underline"
						onclick={() => {
							controller.anchorDraftFor = message.id;
							anchorText = '';
						}}
					>
						{t('chat.anchors.anchorHere')}
					</button>
				{/if}
			{/if}
		{/snippet}
		{#snippet tail()}
			{#if controller.pendingInteractions.length > 0}
				<div class="mb-1 flex flex-col gap-2">
					<InteractionPrompt {controller} />
				</div>
			{/if}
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
						aria-label={t('chat.chatTranscript.locateTool', {
							name: entry.name,
						})}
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
		{/snippet}
	</TranscriptScroller>
{:else}
	{#if !selectedId && !controller.transcript.error}
		<ChatWelcome {controller} />
	{:else}
		<div class="min-h-0 flex-1 overflow-y-auto">
			<div class="mx-auto flex max-w-3xl flex-col gap-3 px-4 py-4">
				{#if controller.transcript.loading && !controller.transcript.data && selectedId}
					<Skeleton shape="block" height="72px" class="rounded-lg" />
					<Skeleton shape="block" height="72px" class="rounded-lg" />
					<Skeleton shape="block" height="72px" class="rounded-lg" />
				{:else if controller.transcript.error}
					<ErrorState
						title={t('chat.chatTranscript.loadFailed')}
						description={controller.transcript.error}
						onretry={() => controller.transcript.reload()}
						class="rounded-lg border border-border bg-card"
					/>
				{:else}
					<EmptyState
						icon="sparkles"
						title={t('chat.chatTranscript.emptyTitle')}
						description={t('chat.chatTranscript.emptyDescription')}
						class="rounded-lg border border-border bg-card"
					/>
				{/if}
			</div>
		</div>
	{/if}
{/if}
