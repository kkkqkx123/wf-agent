<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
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
	const outcome = $derived(tree.lastOutcome);
</script>

{#if tree.inflight || tree.busy}
	{#if preferences.reasoningVisible && tree.inflight?.reasoning}
		<ReasoningBlock content={tree.inflight.reasoning} streaming />
	{/if}
	{#if tree.inflight?.text}
		<StreamMarkdown content={tree.inflight.text} />
	{:else}
		<div class="flex items-center gap-2 px-1 py-2 text-caption text-muted-foreground">
			<Icon name="loader" size="sm" class="animate-spin" />
			{tree.inflight ? t('chat.treeTranscript.waitingReply') : t('chat.treeTranscript.busy')}
		</div>
	{/if}
{:else if outcome === 'failed'}
	<div
		role="status"
		class="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-caption text-destructive"
	>
		{tree.lastError || tree.error}
	</div>
{:else if outcome === 'cancelled'}
	<p role="status" class="text-caption text-muted-foreground">
		{t('chat.chatTranscript.runStopped')}
	</p>
{:else if outcome === 'completed'}
	<p role="status" class="sr-only">
		{t('chat.chatTranscript.runCompleted')}
	</p>
{/if}
{#if tree.tools.length > 0}
	<div class="mt-2 flex flex-col gap-1">
		{#each tree.tools as tool (tool.callId)}
			<!-- Tree turn.tool frames carry only the name and the success flag:
				no input, output or duration exists to expand into a full card. -->
			<div class="surface flex items-center gap-2 px-3 py-2">
				<StatusBadge status={tool.success ? 'completed' : 'failed'} size="sm" />
				<span class="min-w-0 flex-1 truncate font-mono text-caption text-foreground">
					{tool.toolName}
				</span>
			</div>
		{/each}
	</div>
{/if}
{#if tree.busy}
	<div class="mt-2 flex items-center gap-2">
		<Button variant="outline" size="sm" onclick={() => controller.stop()}>
			<Icon name="square" size="xs" />
			{t('chat.chatTranscript.stop')}
		</Button>
	</div>
{/if}
