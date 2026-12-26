<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import ToolCallCard from '#lib/components/domain/ToolCallCard.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import ReasoningBlock from '#lib/components/chat/ReasoningBlock.svelte';
	import StreamMarkdown from '#lib/components/chat/LazyStreamMarkdown.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { t } from '#lib/i18n';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import type { ToolCallEntry } from '#lib/types/models';
	import type { TreeTurnTool } from '#lib/services/conversation-tree';

	/** Live tail of a tree turn: the answer streams under the previewed node,
	 * so it renders below the projected path instead of inside it. */
	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
	const outcome = $derived(tree.lastOutcome);

	/** Serialize an optional wire payload into the card's text field;
	 * absent detail fields (older servers) collapse to an empty body. */
	function payloadText(value: unknown): string {
		if (value === undefined || value === null) return '';
		if (typeof value === 'string') return value;
		try {
			return JSON.stringify(value, null, 2);
		} catch {
			return String(value);
		}
	}

	/** Lift a tree tool frame into the shared card entry shape. The card
	 * owns preview, expansion, copy and duration rendering; no spill fetch
	 * happens here because tree frames never carry a spill ref. */
	function toEntry(tool: TreeTurnTool): ToolCallEntry {
		return {
			id: tool.callId,
			name: tool.toolName,
			kind: '',
			status: tool.success ? 'completed' : 'failed',
			startedAt: '',
			durationMs: tool.durationMs ?? 0,
			input: payloadText(tool.input),
			output: payloadText(tool.output),
			error: tool.error,
			truncated: tool.truncated,
			nodeId: tool.nodeId,
		};
	}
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
{#if tree.workspaceNotice}
	<p role="status" class="px-1 py-2 text-caption text-muted-foreground">
		{tree.workspaceNotice}
	</p>
{/if}
{#if tree.tools.length > 0}
	<div class="mt-2 flex flex-col gap-1">
		{#each tree.tools as tool (tool.callId)}
			<ToolCallCard entry={toEntry(tool)} />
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
