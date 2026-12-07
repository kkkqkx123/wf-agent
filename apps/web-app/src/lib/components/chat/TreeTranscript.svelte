<script lang="ts">
	import MessageBubble from '#lib/components/domain/MessageBubble.svelte';
	import ReasoningBlock from '#lib/components/chat/ReasoningBlock.svelte';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import TranscriptScroller from '#lib/components/chat/TranscriptScroller.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { isTranscriptAnchor } from '#lib/chat/transcript-anchors';
	import { t } from '#lib/i18n';
	import { preferences } from '#lib/stores/preferences.svelte';
	import type { LoopMessage } from '#lib/types/models';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
</script>

{#if tree.error && tree.bubbles.length === 0 && !tree.inflight}
	<div class="min-h-0 flex-1 p-4">
		<ErrorState
			title={t('chat.treeTranscript.unavailableTitle')}
			description={tree.error}
			onretry={() => void tree.refresh()}
		/>
	</div>
{:else if controller.showTranscript}
	<TranscriptScroller
		items={tree.bubbles}
		itemKey={(message: LoopMessage) => message.id}
		isAnchor={isTranscriptAnchor}
		activity={controller.activity}
		resetKey={`tree:${tree.sessionId ?? ''}:${tree.selectedNodeId ?? ''}`}
		contentClass="mx-auto max-w-3xl px-4 py-4"
		class="min-h-0 flex-1"
	>
		{#snippet renderItem(message: LoopMessage)}
			<MessageBubble {message} />
		{/snippet}
		{#snippet tail()}
			{#if preferences.reasoningVisible && tree.inflight?.reasoning}
				<ReasoningBlock content={tree.inflight.reasoning} streaming />
			{/if}
			{#if tree.inflight}
				{#if tree.inflight.text}
					<StreamMarkdown content={tree.inflight.text} />
				{:else}
					<div class="flex items-center gap-2 px-1 py-2 text-caption text-muted-foreground">
						<Icon name="loader" size={14} class="animate-spin" />
						Waiting for the branch response
					</div>
				{/if}
			{/if}
			{#if tree.tools.length > 0}
				<div class="mt-2 flex flex-wrap gap-1.5">
					{#each tree.tools as tool (tool.callId)}
						<span
							class="inline-flex items-center gap-1 rounded-full border border-border bg-muted/40 px-2 py-0.5 text-micro text-muted-foreground"
							title={tool.success ? 'Tool succeeded' : 'Tool failed'}
						>
							<Icon name="terminal" size={11} />
							{tool.toolName}
						</span>
					{/each}
				</div>
			{/if}
		{/snippet}
	</TranscriptScroller>
{:else}
	<div class="flex min-h-0 flex-1 items-center justify-center p-6">
		<EmptyState
			icon="git-branch"
			title={t('chat.treeTranscript.startTitle')}
			description={t('chat.treeTranscript.startDescription')}
		/>
	</div>
{/if}
