<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { t } from '#lib/i18n';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { cn } from '#lib/ui/cn';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';
	import type { TreeNodeView } from '#lib/services/conversation-tree';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	const tree = $derived(controller.tree);
	let expanded = $state(false);
	let zoom = $state(1);

	const nodes = $derived(tree.nodes.filter((node) => !node.deleted && node.id !== 'root'));

	const depthById = $derived.by(() => {
		const byId = new SvelteMap(nodes.map((node) => [node.id, node]));
		const result = new SvelteMap<string, number>();
		for (const node of nodes) {
			let depth = 0;
			let parent = node.parent;
			const seen = new SvelteSet<string>();
			while (parent && byId.has(parent) && !seen.has(parent)) {
				seen.add(parent);
				parent = byId.get(parent)?.parent ?? '';
				depth += 1;
			}
			result.set(node.id, depth);
		}
		return result;
	});

	const activePath = $derived.by(() => {
		const byId = new SvelteMap(nodes.map((node) => [node.id, node]));
		const path = new SvelteSet<string>();
		let current = tree.selectedNodeId ?? tree.activeLeaf;
		while (current && byId.has(current) && !path.has(current)) {
			path.add(current);
			current = byId.get(current)?.parent ?? '';
		}
		return path;
	});

	interface PlacedNode {
		node: TreeNodeView;
		x: number;
		y: number;
	}

	const layout = $derived.by(() => {
		const columns = new SvelteMap<number, TreeNodeView[]>();
		for (const node of nodes) {
			const depth = depthById.get(node.id) ?? 0;
			const bucket = columns.get(depth) ?? [];
			bucket.push(node);
			columns.set(depth, bucket);
		}
		const placed: PlacedNode[] = [];
		let maxRows = 1;
		for (const [depth, bucket] of [...columns.entries()].sort((a, b) => a[0] - b[0])) {
			maxRows = Math.max(maxRows, bucket.length);
			bucket
				.sort((a, b) => a.ordinal - b.ordinal || a.created_at - b.created_at)
				.forEach((node, index) => {
					placed.push({ node, x: depth * 190, y: index * 76 });
				});
		}
		const byId = new SvelteMap(placed.map((entry) => [entry.node.id, entry]));
		const width = Math.max(320, (columns.size + 1) * 190);
		const height = Math.max(180, maxRows * 76);
		return { placed, byId, width, height };
	});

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
</script>

<div class="pointer-events-none absolute top-2 right-2 z-20 flex flex-col items-end gap-1">
	<button
		type="button"
		class="pointer-events-auto flex items-center gap-2 rounded-lg border border-border bg-card/95 px-2 py-1.5 text-caption shadow-sm backdrop-blur transition-colors hover:bg-[hsl(var(--state-hover))]"
		onclick={() => (expanded = !expanded)}
		title={expanded ? t('chat.treeCanvas.collapseTitle') : t('chat.treeCanvas.expandTitle')}
	>
		<Icon name="git-branch" size={13} class="text-muted-foreground" />
		<span class="font-medium">{t('chat.treeCanvas.chipLabel')}</span>
		<span class="text-muted-foreground">{nodes.length}</span>
		<Icon name={expanded ? 'minimize' : 'maximize'} size={12} class="text-muted-foreground" />
	</button>
	{#if !expanded && nodes.length > 0}
		<button
			type="button"
			class="pointer-events-auto overflow-hidden rounded-lg border border-border bg-card/95 p-1 shadow-sm backdrop-blur"
			onclick={() => (expanded = true)}
			title={t('chat.treeCanvas.openTitle')}
		>
			<svg
				viewBox={`0 0 ${layout.width} ${layout.height}`}
				class="h-24 w-44"
				role="img"
				aria-label={t('chat.treeCanvas.previewLabel')}
			>
				{#each layout.placed as entry (entry.node.id)}
					{#if layout.byId.has(entry.node.parent)}
						<line
							x1={layout.byId.get(entry.node.parent)?.x ?? 0}
							y1={(layout.byId.get(entry.node.parent)?.y ?? 0) + 24}
							x2={entry.x}
							y2={entry.y}
							class="stroke-border"
							stroke-width="2"
						/>
					{/if}
				{/each}
				{#each layout.placed as entry (entry.node.id)}
					<rect
						x={entry.x}
						y={entry.y}
						width="120"
						height="48"
						rx="8"
						class={nodeClass(entry.node)}
						stroke-width={entry.node.id === tree.selectedNodeId ? 2.5 : 1}
					/>
					<text x={entry.x + 10} y={entry.y + 20} class="fill-foreground" font-size="10">
						{label(entry.node).slice(0, 16)}
					</text>
					<text x={entry.x + 10} y={entry.y + 36} class="fill-muted-foreground" font-size="8">
						{entry.node.kind}
					</text>
				{/each}
			</svg>
		</button>
	{/if}
</div>

{#if expanded}
	<div
		class="absolute inset-0 z-30 flex items-center justify-center bg-background/60 p-4 backdrop-blur-sm"
	>
		<div
			class="flex h-full w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-border bg-card shadow-xl"
		>
			<div class="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
				<Icon name="git-branch" size={14} class="text-muted-foreground" />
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
				<svg
					viewBox={`0 0 ${layout.width} ${layout.height}`}
					width={layout.width * zoom}
					height={layout.height * zoom}
					role="img"
					aria-label={t('chat.treeCanvas.treeLabel')}
				>
					{#each layout.placed as entry (entry.node.id)}
						{#if layout.byId.has(entry.node.parent)}
							<line
								x1={layout.byId.get(entry.node.parent)?.x ?? 0}
								y1={(layout.byId.get(entry.node.parent)?.y ?? 0) + 24}
								x2={entry.x}
								y2={entry.y}
								class="stroke-border"
								stroke-width="2"
							/>
						{/if}
					{/each}
					{#each layout.placed as entry (entry.node.id)}
						<g
							role="button"
							tabindex="0"
							aria-label={`Select node ${label(entry.node)}`}
							class="cursor-pointer"
							onclick={() => tree.selectNode(entry.node.id)}
							onkeydown={(event) => {
								if (event.key === 'Enter' || event.key === ' ') {
									event.preventDefault();
									tree.selectNode(entry.node.id);
								}
							}}
						>
							<rect
								x={entry.x}
								y={entry.y}
								width="150"
								height="52"
								rx="8"
								class={cn(nodeClass(entry.node))}
								stroke-width={entry.node.id === tree.selectedNodeId ? 2.5 : 1}
							/>
							<text x={entry.x + 10} y={entry.y + 21} class="fill-foreground" font-size="11">
								{label(entry.node).slice(0, 20)}
							</text>
							<text x={entry.x + 10} y={entry.y + 38} class="fill-muted-foreground" font-size="9">
								{entry.node.kind}
								{entry.node.dirty ? ` · ${t('chat.treeCanvas.staleSuffix')}` : ''}
								{entry.node.id === tree.activeLeaf ? ` · ${t('chat.treeCanvas.activeSuffix')}` : ''}
							</text>
						</g>
					{/each}
				</svg>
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
