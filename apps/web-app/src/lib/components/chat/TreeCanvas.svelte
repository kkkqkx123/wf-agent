<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { t } from '#lib/i18n';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { trapFocus } from '#lib/ui/focus-trap';
	import { cn } from '#lib/ui/cn';
	import { pathToRoot, columnLayout } from '#lib/chat/tree-layout';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import type { TreeNodeView } from '#lib/services/conversation-tree';

	/** Geometry and hit targets of the tree canvas.
	 *
	 * Depth, ancestry and column placement come from pure helpers; this
	 * component only draws the result and routes clicks to the preview.
	 */
	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
	let expanded = $state(false);
	let zoom = $state(1);
	let expandedOverlay: HTMLDivElement | null = $state(null);

	// The expanded canvas behaves like a local overlay: Tab cycles inside it
	// and focus returns to the chip that opened it once it collapses.
	$effect(() => {
		if (!expanded || !expandedOverlay) return;
		const trap = trapFocus(expandedOverlay);
		return () => trap.destroy();
	});

	function onWindowKeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape' && expanded) {
			event.stopPropagation();
			expanded = false;
		}
	}

	const nodes = $derived(tree.nodes.filter((node) => !node.deleted && node.id !== 'root'));
	const layout = $derived(columnLayout(nodes));
	const activePath = $derived(pathToRoot(nodes, tree.selectedNodeId ?? tree.activeLeaf));

	/** Node box in each surface: the chip stays compact, the overlay is readable. */
	const PREVIEW_BOX = { width: 120, height: 48, title: 10, subtitle: 8, label: 16 };
	const OVERLAY_BOX = { width: 150, height: 52, title: 11, subtitle: 9, label: 20 };

	function label(node: TreeNodeView): string {
		if (node.label) return node.label;
		if (node.kind === 'premise') return 'Premise';
		return node.id.slice(0, 8);
	}

	function nodeClass(node: TreeNodeView): string {
		if (node.reply?.state === 'pending') return 'fill-info/15 stroke-info';
		if (node.dirty) return 'fill-warning/15 stroke-warning';
		if (node.kind === 'premise') return 'fill-muted stroke-border';
		if (activePath.has(node.id)) return 'fill-primary/15 stroke-primary';
		return 'fill-card stroke-border';
	}

	/** Edge from the parent's bottom centre into the node's top left area. */
	function edgeFrom(node: TreeNodeView): { x1: number; y1: number } | null {
		const parent = layout.byId.get(node.parent);
		if (!parent) return null;
		return { x1: parent.x, y1: parent.y + 24 };
	}
</script>

{#snippet diagram(box: typeof PREVIEW_BOX, interactive: boolean)}
	<svg
		viewBox={`0 0 ${layout.width} ${layout.height}`}
		{...interactive ? { class: 'select-none' } : { class: 'h-24 w-44 select-none' }}
		{...interactive ? { width: layout.width * zoom, height: layout.height * zoom } : {}}
		role="img"
		aria-label={interactive ? t('chat.treeCanvas.treeLabel') : t('chat.treeCanvas.previewLabel')}
	>
		{#each layout.placed as entry (entry.node.id)}
			{@const edge = edgeFrom(entry.node)}
			{#if edge}
				<line
					x1={edge.x1}
					y1={edge.y1}
					x2={entry.x}
					y2={entry.y}
					class="stroke-border"
					stroke-width="2"
				/>
			{/if}
		{/each}
		{#each layout.placed as entry (entry.node.id)}
			{@const selected = entry.node.id === tree.selectedNodeId}
			{#if interactive}
				<g
					role="button"
					tabindex="0"
					aria-label={t('chat.treeCanvas.selectNode', { name: label(entry.node) })}
					class="cursor-pointer"
					onclick={() => tree.selectNode(entry.node.id)}
					onkeydown={(event) => {
						if (event.key === 'Enter' || event.key === ' ') {
							event.preventDefault();
							tree.selectNode(entry.node.id);
						}
					}}
				>
					{@render nodeShape(entry.node, entry.x, entry.y, box, selected)}
				</g>
			{:else}
				{@render nodeShape(entry.node, entry.x, entry.y, box, selected)}
			{/if}
		{/each}
	</svg>
{/snippet}

{#snippet nodeShape(
	node: TreeNodeView,
	x: number,
	y: number,
	box: typeof PREVIEW_BOX,
	selected: boolean,
)}
	<rect
		{x}
		{y}
		width={box.width}
		height={box.height}
		rx="8"
		class={cn(nodeClass(node))}
		stroke-width={selected ? 2.5 : 1}
	/>
	<text x={x + 10} y={y + box.height / 2 - 4} class="fill-foreground" font-size={box.title}>
		{label(node).slice(0, box.label)}
	</text>
	<text
		x={x + 10}
		y={y + box.height / 2 + 12}
		class="fill-muted-foreground"
		font-size={box.subtitle}
	>
		{node.kind}
		{node.dirty ? ` · ${t('chat.treeCanvas.staleSuffix')}` : ''}
		{node.id === tree.activeLeaf ? ` · ${t('chat.treeCanvas.activeSuffix')}` : ''}
	</text>
{/snippet}

<div
	class="pointer-events-none absolute top-2 right-2 z-canvas-float flex flex-col items-end gap-1"
>
	<button
		type="button"
		class="pointer-events-auto flex items-center gap-2 surface-float px-2 py-1.5 text-caption backdrop-blur transition-colors hover:bg-[hsl(var(--state-hover))]"
		onclick={() => (expanded = !expanded)}
		title={expanded ? t('chat.treeCanvas.collapseTitle') : t('chat.treeCanvas.expandTitle')}
	>
		<Icon name="git-branch" size="sm" class="text-muted-foreground" />
		<span class="font-medium">{t('chat.treeCanvas.chipLabel')}</span>
		<span class="text-muted-foreground">{nodes.length}</span>
		<Icon name={expanded ? 'minimize' : 'maximize'} size="xs" class="text-muted-foreground" />
	</button>
	{#if !expanded && nodes.length > 0}
		<button
			type="button"
			class="pointer-events-auto overflow-hidden surface-float p-1 backdrop-blur"
			onclick={() => (expanded = true)}
			title={t('chat.treeCanvas.openTitle')}
		>
			{@render diagram(PREVIEW_BOX, false)}
		</button>
	{/if}
</div>

<svelte:window onkeydown={onWindowKeydown} />

{#if expanded}
	<div
		bind:this={expandedOverlay}
		class="absolute inset-0 z-canvas-float flex items-center justify-center bg-background/60 p-4 backdrop-blur-sm"
	>
		<div class="flex h-full w-full max-w-5xl flex-col overflow-hidden surface-float rounded-xl">
			<div class="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
				<Icon name="git-branch" size="sm" class="text-muted-foreground" />
				<span class="text-body font-semibold">{t('chat.treeCanvas.heading')}</span>
				<span class="text-caption text-muted-foreground">
					{t('chat.treeCanvas.summary', { nodes: nodes.length, branches: tree.leaves.length })}
				</span>
				<span class="flex-1"></span>
				<IconButton
					icon="minus"
					label={t('chat.treeCanvas.zoomOut')}
					compact
					onclick={() => (zoom = Math.max(0.5, zoom - 0.15))}
				/>
				<button
					type="button"
					class="rounded-md px-1.5 py-1 text-micro text-muted-foreground hover:text-foreground"
					onclick={() => (zoom = 1)}
				>
					{Math.round(zoom * 100)}%
				</button>
				<IconButton
					icon="plus"
					label={t('chat.treeCanvas.zoomIn')}
					compact
					onclick={() => (zoom = Math.min(1.8, zoom + 0.15))}
				/>
				<IconButton
					icon="x"
					label={t('chat.treeCanvas.closeTitle')}
					compact
					onclick={() => (expanded = false)}
				/>
			</div>
			<div class="min-h-0 flex-1 overflow-auto bg-muted/20 p-4">
				{@render diagram(OVERLAY_BOX, true)}
			</div>
			<div
				class="flex shrink-0 items-center gap-2 border-t border-border px-3 py-2 text-caption text-muted-foreground"
			>
				<span>{t('chat.treeCanvas.hint')}</span>
				<span class="flex-1"></span>
				<button
					type="button"
					class="rounded-md border border-border px-2 py-1 hover:bg-[hsl(var(--state-hover))]"
					disabled={!tree.selectedNodeId || tree.busy}
					onclick={() => tree.selectedNodeId && void tree.setActiveLeaf(tree.selectedNodeId)}
				>
					{t('chat.treeCanvas.makeActive')}
				</button>
			</div>
		</div>
	</div>
{/if}
