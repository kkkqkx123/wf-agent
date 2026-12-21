<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Composer from '#lib/components/chat/Composer.svelte';
	import WorkflowInputForm from '#lib/components/chat/WorkflowInputForm.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import DecisionMap from '#lib/components/chat/DecisionMap.svelte';
	import TreeBranchBar from '#lib/components/chat/TreeBranchBar.svelte';
	import { NEW_SESSION } from '#lib/stores/sessions.svelte';
	import { getLocale, t, type MessageKey } from '#lib/i18n';
	import { recordStarterUsage, type StarterSuggestion } from '#lib/services/starters';
	import { starters } from '#lib/chat/starter-store.svelte';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	// Fallback chips when the backend is unreachable or returns nothing.
	// Ids are absent, so no usage is recorded for fallback picks.
	const SUGGESTION_KEYS = [
		'chat.chatComposerBar.suggestSummary',
		'chat.chatComposerBar.suggestTools',
		'chat.chatComposerBar.suggestPlan',
	] as const satisfies readonly MessageKey[];

	const HEIGHT_KEY = 'wf.chat.composer.height';
	const MIN_HEIGHT = 180;
	const MAX_RATIO = 0.75;

	interface Props {
		controller: ChatSessionController;
		fullscreen?: boolean;
		onToggleFullscreen?: () => void;
		externalDrop?: File[] | null;
		onexternalDropConsumed?: () => void;
	}

	let {
		controller,
		fullscreen = $bindable(false),
		onToggleFullscreen,
		externalDrop = null,
		onexternalDropConsumed,
	}: Props = $props();

	const selectedId = $derived(controller.selectedId);
	const locale = $derived(getLocale());

	let root = $state<HTMLDivElement | null>(null);
	let composerHeight = $state<number | null>(null);

	$effect(() => {
		if (controller.executionType !== 'workflow') return;
		const id = controller.workflowId.trim();
		if (!id) return;
		void controller.loadWorkflowVariables(id);
	});

	$effect(() => {
		try {
			const raw = localStorage.getItem(HEIGHT_KEY);
			const parsed = raw === null ? NaN : Number.parseInt(raw, 10);
			composerHeight = Number.isFinite(parsed) && parsed >= MIN_HEIGHT ? parsed : null;
		} catch {
			composerHeight = null;
		}
	});

	// The rendered bar height becomes --composer-dock-height on the chat
	// column, so the transcript can reserve bottom room and fade its tail
	// while the input, attachments and queued messages grow the dock.
	$effect(() => {
		const node = root;
		if (!node) return;
		const host = node.closest<HTMLElement>('[data-chat-dock]') ?? document.documentElement;
		const publish = () => {
			host.style.setProperty('--composer-dock-height', `${node.offsetHeight}px`);
		};
		publish();
		const observer = new ResizeObserver(publish);
		observer.observe(node);
		return () => {
			observer.disconnect();
			host.style.removeProperty('--composer-dock-height');
		};
	});

	// Starters come from the shared store; the welcome screen and this bar
	// read the same request and the same fallback decision.
	$effect(() => {
		void starters.load(locale);
	});

	const fallback = $derived(SUGGESTION_KEYS.map((key) => ({ title: t(key), content: t(key) })));
	const suggestions = $derived(
		starters.suggestions === null
			? []
			: starters.suggestions.length > 0 || starters.backendOk
				? starters.suggestions
				: fallback,
	);

	/** Starter awaiting usage credit; cleared on session switch. */
	let pendingStarterId = $state<string | null>(null);

	$effect(() => {
		void selectedId;
		pendingStarterId = null;
	});

	function handleSend(message: Parameters<ChatSessionController['sendText']>[0]): boolean {
		const accepted = controller.sendText(message);
		if (accepted && pendingStarterId) void recordStarterUsage(pendingStarterId);
		pendingStarterId = null;
		return accepted;
	}

	function persistHeight(next: number | null): void {
		composerHeight = next;
		try {
			if (next === null) localStorage.removeItem(HEIGHT_KEY);
			else localStorage.setItem(HEIGHT_KEY, String(next));
		} catch {
			// Storage may be unavailable; the in-memory height still applies.
		}
	}

	function resetHeight(): void {
		persistHeight(null);
	}

	function clampHeight(next: number): number {
		const max = Math.floor(window.innerHeight * MAX_RATIO);
		return Math.min(Math.max(next, MIN_HEIGHT), Math.max(max, MIN_HEIGHT));
	}

	function onResizeHandle(delta: number): void {
		persistHeight(clampHeight((composerHeight ?? 240) + delta));
	}

	function toggleFullscreen(): void {
		if (onToggleFullscreen) onToggleFullscreen();
		else fullscreen = !fullscreen;
	}

	function onkeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape' && fullscreen) {
			event.stopPropagation();
			toggleFullscreen();
		}
	}
</script>

<svelte:window {onkeydown} />

<div
	bind:this={root}
	class="relative border-t border-border px-3 pt-1 pb-2.5 {fullscreen
		? 'min-h-0 flex-1 overflow-y-auto'
		: 'shrink-0'}"
>
	{#if !fullscreen}
		<ResizeHandle
			label={t('chat.composer.resizeHandle')}
			disabled={fullscreen}
			class="absolute top-0 right-0 left-0 h-3 text-muted-foreground hover:text-foreground"
			pillClass="h-1 w-12 bg-border hover:bg-primary/50"
			pillActiveClass="bg-primary"
			onResize={onResizeHandle}
			onReset={resetHeight}
		/>
	{/if}
	<div
		class="mx-auto w-full max-w-chat-content {composerHeight !== null && !fullscreen
			? 'flex min-h-0 flex-col'
			: ''} {fullscreen ? 'flex h-full min-h-0 flex-col' : ''}"
		style:height={composerHeight !== null && !fullscreen ? `${composerHeight}px` : undefined}
	>
		{#if controller.viewKind === 'tree'}
			{#if selectedId}
				<TreeBranchBar {controller} />
			{/if}
		{:else}
			<DecisionMap {controller} />
		{/if}
		{#if controller.viewKind === 'tree' && controller.tree.preview.diverged}
			<p class="mb-1 flex items-start gap-1.5 px-1 text-micro text-warning">
				<Icon name="git-branch" size="xs" class="mt-0.5 shrink-0" />
				<span>
					{t('chat.treeBranchBar.previewNotice', {
						id: controller.tree.preview.previewId?.slice(0, 8) ?? '',
					})}
				</span>
			</p>
		{/if}
		<div
			class="rounded-xl border border-border bg-muted/30 p-2.5 {composerHeight !== null &&
			!fullscreen
				? 'flex min-h-0 flex-1 flex-col overflow-y-auto'
				: ''} {fullscreen ? 'flex min-h-0 flex-1 flex-col' : ''}"
		>
			<WorkflowInputForm {controller} />
			<Composer
				bind:model={controller.model}
				bind:agent={controller.agentId}
				bind:workflow={controller.workflowId}
				bind:executionType={controller.executionType}
				lockExecutionType={selectedId !== null}
				busy={controller.busy}
				draftKey={selectedId ?? NEW_SESSION}
				{suggestions}
				showSuggestions={controller.showStarters}
				{fullscreen}
				grow={composerHeight !== null && !fullscreen}
				onToggleFullscreen={toggleFullscreen}
				onResetHeight={resetHeight}
				onsend={handleSend}
				onstop={() => controller.stop()}
				oncommand={(action, arg) => controller.COMMANDS[action](arg)}
				onSuggestionSelect={(suggestion) => {
					pendingStarterId = suggestion.id ?? null;
				}}
				{externalDrop}
				{onexternalDropConsumed}
			/>
		</div>
	</div>
</div>
