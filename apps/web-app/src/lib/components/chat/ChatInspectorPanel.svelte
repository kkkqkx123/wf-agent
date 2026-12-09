<script lang="ts">
	import SessionInspector from '#lib/components/domain/SessionInspector.svelte';
	import TreeSessionInspector from '#lib/components/chat/TreeSessionInspector.svelte';
	import { streamFor } from '#lib/stores/stream-run.svelte';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const run = $derived(streamFor(controller.selectedId ?? 'new'));

	const selectedId = $derived(controller.selectedId);
</script>

{#if controller.viewKind === 'tree'}
	<TreeSessionInspector {controller} />
{:else}
	<SessionInspector
		sessionId={selectedId ?? ''}
		bind:tab={controller.tab}
		revision={controller.revision}
		busy={controller.runPhase !== 'idle' && controller.runPhase !== 'done'}
		liveStatuses={{
			...Object.fromEntries(controller.projectedTools.map((tool) => [tool.name, tool.status])),
			...Object.fromEntries(
				controller.projectedSubAgents.map((agent) => [
					agent.name,
					agent.success === null ? 'running' : agent.success ? 'completed' : 'failed',
				]),
			),
		}}
		liveNode={controller.miniCurrentNode}
		focusId={controller.miniSelected}
		usage={run.belongsTo(selectedId ?? '') ? run.usage : null}
		onnodeselect={(id) => {
			if (id) {
				controller.focusToolFromNode(id);
			}
		}}
		class="h-full"
	/>
{/if}
