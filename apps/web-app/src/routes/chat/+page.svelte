<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import SplitView from '#lib/components/layout/SplitView.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import ChatSessionHeader from '#lib/components/chat/ChatSessionHeader.svelte';
	import Transcript from '#lib/components/chat/Transcript.svelte';
	import TreeCanvas from '#lib/components/chat/TreeCanvas.svelte';
	import ChatComposerBar from '#lib/components/chat/ChatComposerBar.svelte';
	import ChatSessionRail from '#lib/components/chat/ChatSessionRail.svelte';
	import ChatSessionSheet from '#lib/components/chat/ChatSessionSheet.svelte';
	import ChatInspectorPanel from '#lib/components/chat/ChatInspectorPanel.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import { parseListParams } from '#lib/utils/route';
	import { t } from '#lib/i18n';

	const initial = parseListParams(page.url as unknown as URL);
	const controller = new ChatSessionController(initial.tab);
	let panelOpen = $state(initial.panel !== 'closed');
	let composerExpanded = $state(false);
	let sessionSheetOpen = $state(false);

	const selectedId = $derived(controller.selectedId);
	const tab = $derived(controller.tab);

	$effect(() => {
		controller.syncAddress(tab, panelOpen);
	});

	onMount(() => {
		controller.loadDefaultModel();
		controller.loadDefaultAgent();
	});
</script>

<SplitView
	inspectorTitle={t('chat.inspectorTitle')}
	inspectorOpen={panelOpen && selectedId !== null}
	oninspectorclose={() => (panelOpen = false)}
	class="h-full"
>
	<PageShell contained={false} contentClass="overflow-hidden">
		{#snippet header()}
			<div class="flex min-w-0 flex-1 items-center">
				<IconButton
					icon="panel-left"
					label={t('chat.sessionSheet.open')}
					compact
					class="shrink-0 lg:hidden"
					onclick={() => (sessionSheetOpen = true)}
				/>
				<div class="min-w-0 flex-1">
					<ChatSessionHeader {controller} />
				</div>
			</div>
		{/snippet}

		<div class="flex h-full min-h-0">
			<ChatSessionRail />
			<!-- data-chat-dock scopes the runtime --composer-dock-height variable:
				the composer bar publishes its height here and the transcript
				reads it, so the token never leaks past this column. -->
			<div class="flex min-h-0 min-w-0 flex-1 flex-col" data-chat-dock>
				{#if controller.viewKind === 'tree' && selectedId}
					<TreeCanvas {controller} />
				{/if}
				{#if !composerExpanded}
					<Transcript {controller} />
				{/if}
				<ChatComposerBar
					{controller}
					bind:fullscreen={composerExpanded}
					onToggleFullscreen={() => (composerExpanded = !composerExpanded)}
				/>
			</div>
		</div>
	</PageShell>

	{#snippet inspector()}
		<ChatInspectorPanel {controller} />
	{/snippet}
</SplitView>

<ChatSessionSheet bind:open={sessionSheetOpen} />
