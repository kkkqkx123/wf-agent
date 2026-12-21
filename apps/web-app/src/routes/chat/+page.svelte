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
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import { parseListParams } from '#lib/utils/route';
	import { t } from '#lib/i18n';

	const initial = parseListParams(page.url as unknown as URL);
	const controller = new ChatSessionController(initial.tab);
	let panelOpen = $state(initial.panel !== 'closed');
	let composerExpanded = $state(false);
	let sessionSheetOpen = $state(false);
	let draggingFiles = $state(false);
	let dragDepth = 0;
	let droppedFiles = $state<File[] | null>(null);

	function carriesFiles(event: DragEvent): boolean {
		return Array.from(event.dataTransfer?.types ?? []).includes('Files');
	}

	function onDockDragEnter(event: DragEvent): void {
		if (!carriesFiles(event)) return;
		event.preventDefault();
		dragDepth += 1;
		draggingFiles = true;
	}

	function onDockDragOver(event: DragEvent): void {
		if (!carriesFiles(event)) return;
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
		draggingFiles = true;
	}

	function onDockDragLeave(event: DragEvent): void {
		if (!carriesFiles(event)) return;
		event.preventDefault();
		dragDepth = Math.max(0, dragDepth - 1);
		if (dragDepth === 0) draggingFiles = false;
	}

	function onDockDrop(event: DragEvent): void {
		if (!carriesFiles(event)) return;
		dragDepth = 0;
		draggingFiles = false;
		// The composer editor handles drops on itself and stops here after
		// preventing the browser default; avoid staging the same files twice.
		if (event.defaultPrevented) return;
		event.preventDefault();
		const files = Array.from(event.dataTransfer?.files ?? []);
		if (files.length > 0) droppedFiles = files;
	}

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
			<div
				class="relative flex min-h-0 min-w-0 flex-1 flex-col"
				data-chat-dock
				role="presentation"
				ondragenter={onDockDragEnter}
				ondragover={onDockDragOver}
				ondragleave={onDockDragLeave}
				ondrop={onDockDrop}
			>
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
					externalDrop={droppedFiles}
					onexternalDropConsumed={() => (droppedFiles = null)}
				/>
				{#if draggingFiles}
					<div
						class="pointer-events-none absolute inset-2 z-scrim flex items-center justify-center rounded-xl border-2 border-dashed border-primary/60 bg-background/80 backdrop-blur-sm"
					>
						<div class="flex items-center gap-2 text-body text-foreground">
							<Icon name="file" size="md" />
							<span>{t('chat.composer.dropFiles')}</span>
						</div>
					</div>
				{/if}
			</div>
		</div>
	</PageShell>

	{#snippet inspector()}
		<ChatInspectorPanel {controller} />
	{/snippet}
</SplitView>

<ChatSessionSheet bind:open={sessionSheetOpen} />
