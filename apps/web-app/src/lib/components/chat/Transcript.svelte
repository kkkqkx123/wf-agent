<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import MessageBubble from '#lib/components/domain/MessageBubble.svelte';
	import TranscriptScroller from '#lib/components/chat/TranscriptScroller.svelte';
	import InteractionPrompt from '#lib/components/chat/InteractionPrompt.svelte';
	import ChatWelcome from '#lib/components/chat/ChatWelcome.svelte';
	import LinearStreamTail from '#lib/components/chat/LinearStreamTail.svelte';
	import TreeStreamTail from '#lib/components/chat/TreeStreamTail.svelte';
	import { isTranscriptAnchor } from '#lib/chat/transcript-anchors';
	import { NEW_SESSION } from '#lib/stores/sessions.svelte';
	import { t } from '#lib/i18n';
	import { describeAnchorPosition } from '#lib/chat/anchors';
	import type { LoopMessage } from '#lib/types/models';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	/** One transcript for both conversation shapes.
	 *
	 * Rows, anchors, the context notice and the empty/loading/error states are
	 * identical; only the live tail differs, because a tree turn streams under
	 * a branch while a linear turn streams at the end of the list.
	 */
	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const view = $derived(controller.transcriptView);
	const selectedId = $derived(controller.selectedId);

	/** Scroll position resets on session change, and on preview change in a
	 * tree session because the list then shows a different path. */
	const resetKey = $derived(
		view.kind === 'tree'
			? `tree:${selectedId ?? ''}:${controller.tree.selectedNodeId ?? ''}`
			: (selectedId ?? NEW_SESSION),
	);

	/** Draft summary of the anchor the user is writing. */
	let anchorText = $state('');

	function startAnchor(messageId: string): void {
		anchorText = '';
		controller.anchorsState.openDraft(messageId);
	}

	function saveAnchor(messageId: string): void {
		void controller.createAnchorFor(messageId, anchorText);
	}
</script>

{#if !selectedId && !view.error && view.kind !== 'tree'}
	<ChatWelcome {controller} />
{:else if controller.showTranscript}
	{#if view.contextHidden > 0}
		<div class="mx-auto max-w-3xl px-4 pt-2 text-micro text-muted-foreground">
			{t('chat.chatTranscript.contextHidden', { count: view.contextHidden })}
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
		items={view.messages}
		itemKey={(message: LoopMessage) => message.id}
		isAnchor={isTranscriptAnchor}
		activity={controller.activity}
		{resetKey}
		contentClass="mx-auto max-w-3xl px-4 py-4"
		class="min-h-0 flex-1"
	>
		{#snippet renderItem(message: LoopMessage)}
			{@const shownAnchor = view.anchors.shown.get(message.id)}
			{@const creatable = view.anchors.creatable.has(message.id)}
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
			{:else if creatable && selectedId && !controller.busy}
				{#if controller.anchorsState.draftFor === message.id}
					<div class="mb-1 ml-8 flex flex-col gap-1.5">
						<textarea
							class="min-h-16 w-full rounded-md border border-border bg-card px-2 py-1 text-caption text-card-foreground"
							placeholder={t('chat.anchors.summaryPlaceholder')}
							bind:value={anchorText}></textarea>
						<div class="flex gap-2">
							<Button variant="outline" size="sm" onclick={() => saveAnchor(message.id)}>
								{t('chat.anchors.save')}
							</Button>
							<Button
								variant="ghost"
								size="sm"
								onclick={() => controller.anchorsState.closeDraft()}
							>
								{t('chat.anchors.cancel')}
							</Button>
						</div>
					</div>
				{:else}
					<button
						type="button"
						class="mb-1 ml-8 text-micro text-muted-foreground underline-offset-2 hover:underline"
						onclick={() => startAnchor(message.id)}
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
			{#if view.kind === 'tree'}
				<TreeStreamTail {controller} />
			{:else}
				<LinearStreamTail {controller} />
			{/if}
		{/snippet}
	</TranscriptScroller>
{:else}
	<div class="min-h-0 flex-1 overflow-y-auto">
		<div class="mx-auto flex max-w-3xl flex-col gap-3 px-4 py-4">
			{#if view.loading}
				<Skeleton shape="block" height="72px" class="rounded-lg" />
				<Skeleton shape="block" height="72px" class="rounded-lg" />
				<Skeleton shape="block" height="72px" class="rounded-lg" />
			{:else if view.error}
				<ErrorState
					title={view.kind === 'tree'
						? t('chat.treeTranscript.unavailableTitle')
						: t('chat.chatTranscript.loadFailed')}
					description={view.error}
					onretry={() => controller.refresh()}
					class="rounded-lg border border-border bg-card"
				/>
			{:else if view.kind === 'tree'}
				<EmptyState
					icon="git-branch"
					title={t('chat.treeTranscript.startTitle')}
					description={t('chat.treeTranscript.startDescription')}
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
