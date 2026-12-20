<script lang="ts">
	import type {
		DisplayEdge,
		DisplayNode,
		GraphOverlay,
		GraphPreset,
	} from '#lib/graph/display-model';
	import StatusBadge from '#lib/ui/components/StatusBadge.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { trapFocus } from '#lib/ui/focus-trap';
	import { t } from '#lib/i18n';

	interface Props {
		open: boolean;
		title: string;
		status?: string;
		preset?: GraphPreset;
		nodes: DisplayNode[];
		edges: DisplayEdge[];
		loading?: boolean;
		error?: string | null;
		onretry?: () => void;
		overlays?: GraphOverlay[];
		activeOverlay?: string | null;
		onoverlay?: (id: string | null) => void;
		selectedId?: string | null;
		onselect?: (id: string | null) => void;
		onexpand?: (id: string) => void;
		pulseIds?: string[];
		criticalIds?: string[];
		failedIds?: string[];
		heatTierById?: Record<string, number>;
		decisionIds?: string[];
		heatLabels?: Record<string, string>;
		decisionLabels?: Record<string, string>;
		onshowtools?: () => void;
		onshowtrace?: () => void;
		onshowanalysis?: () => void;
		showanalysis?: boolean;
		onclose: () => void;
	}

	let {
		open,
		title,
		status = '',
		preset = 'execution',
		nodes,
		edges,
		loading = false,
		error = null,
		onretry,
		overlays = [],
		activeOverlay = null,
		onoverlay,
		selectedId = null,
		onselect,
		onexpand,
		pulseIds = [],
		criticalIds = [],
		failedIds = [],
		heatTierById = {},
		decisionIds = [],
		heatLabels = {},
		decisionLabels = {},
		onshowtools,
		onshowtrace,
		onshowanalysis,
		showanalysis = false,
		onclose,
	}: Props = $props();

	function handleKeydown(event: KeyboardEvent): void {
		if (open && event.key === 'Escape') onclose();
	}

	let overlay: HTMLDivElement | null = $state(null);

	// Full-screen focus mode shares the dialog pattern: Tab cycles inside
	// the surface and focus returns to the opener when it closes.
	$effect(() => {
		if (!open || !overlay) return;
		const trap = trapFocus(overlay);
		return () => trap.destroy();
	});
</script>

<svelte:window onkeydown={handleKeydown} />

{#if open}
	<div
		bind:this={overlay}
		class="fixed inset-0 z-overlay flex items-stretch justify-center bg-overlay/70 p-3 backdrop-blur-sm sm:p-6"
		role="dialog"
		aria-modal="true"
		aria-label={title}
	>
		<div class="surface-float flex min-h-0 w-full max-w-[1600px] flex-col overflow-hidden">
			<header class="flex h-12 shrink-0 items-center gap-2 border-b border-border px-4">
				<h2 class="min-w-0 truncate text-title font-semibold">{title}</h2>
				{#if status}
					<StatusBadge {status} size="sm" />
				{/if}
				<span class="ml-auto flex shrink-0 items-center gap-2">
					<span class="text-micro tabular-nums text-muted-foreground">
						{t('domain.graph.overviewCounts', { nodes: nodes.length, edges: edges.length })}
					</span>
					<IconButton icon="x" label={t('common.close')} onclick={onclose} />
				</span>
			</header>
			<div class="min-h-0 flex-1 overflow-y-auto p-3">
				{#await import('./GraphExplorer.svelte') then module}
					<module.default
						{nodes}
						{edges}
						{preset}
						{loading}
						{error}
						{onretry}
						{selectedId}
						{onselect}
						{onexpand}
						{overlays}
						{activeOverlay}
						{onoverlay}
						{pulseIds}
						{criticalIds}
						{failedIds}
						{heatTierById}
						{decisionIds}
						{heatLabels}
						{decisionLabels}
						canvasHeightClass="h-[calc(100vh-14rem)]"
					>
						{#snippet inspector()}
							{#if onshowtools}
								<button
									type="button"
									class="mt-1 text-micro text-foreground underline-offset-2 hover:underline"
									onclick={() => onshowtools?.()}
								>
									{t('domain.inspector.showToolCalls')}
								</button>
							{/if}
							{#if onshowtrace}
								<button
									type="button"
									class="mt-1 text-micro text-foreground underline-offset-2 hover:underline"
									onclick={() => onshowtrace?.()}
								>
									{t('domain.inspector.showNodeTrace')}
								</button>
							{/if}
							{#if showanalysis && onshowanalysis}
								<button
									type="button"
									class="mt-1 text-micro text-foreground underline-offset-2 hover:underline"
									onclick={() => onshowanalysis?.()}
								>
									{t('domain.inspector.showInAnalysis')}
								</button>
							{/if}
						{/snippet}
					</module.default>
				{/await}
			</div>
		</div>
	</div>
{/if}
