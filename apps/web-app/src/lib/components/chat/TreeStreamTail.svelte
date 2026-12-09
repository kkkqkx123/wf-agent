<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ReasoningBlock from '#lib/components/chat/ReasoningBlock.svelte';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { t } from '#lib/i18n';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	/** Live tail of a tree turn: the answer streams under the previewed node,
	 * so it renders below the projected path instead of inside it. */
	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
</script>

{#if tree.inflight || tree.busy}
	{#if preferences.reasoningVisible && tree.inflight?.reasoning}
		<ReasoningBlock content={tree.inflight.reasoning} streaming />
	{/if}
	{#if tree.inflight?.text}
		<StreamMarkdown content={tree.inflight.text} />
	{:else}
		<div class="flex items-center gap-2 px-1 py-2 text-caption text-muted-foreground">
			<Icon name="loader" size={14} class="animate-spin" />
			{tree.inflight ? t('chat.treeTranscript.waitingReply') : t('chat.treeTranscript.busy')}
		</div>
	{/if}
	{#if tree.tools.length > 0}
		<div class="mt-2 flex flex-wrap gap-1.5">
			{#each tree.tools as tool (tool.callId)}
				<span
					class="inline-flex items-center gap-1 rounded-full border border-border bg-muted/40 px-2 py-0.5 text-micro text-muted-foreground"
					title={tool.success
						? t('chat.treeTranscript.toolOk')
						: t('chat.treeTranscript.toolFailed')}
				>
					<Icon name="terminal" size={11} />
					{tool.toolName}
				</span>
			{/each}
		</div>
	{/if}
	{#if tree.busy}
		<div class="mt-2 flex items-center gap-2">
			<Button variant="outline" size="sm" onclick={() => controller.stop()}>
				<Icon name="square" size={12} />
				{t('chat.chatTranscript.stop')}
			</Button>
		</div>
	{/if}
{/if}
