<script lang="ts">
	import type { DisplayEdge, DisplayNode } from '#lib/graph/display-model';
	import { columnPositions, compactPositions } from '#lib/graph/layout';
	import { statusTone, type StatusTone } from '#lib/ui/status';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';
	import Button from '#lib/ui/components/Button.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';

	interface Props {
		nodes: DisplayNode[];
		edges: DisplayEdge[];
		selectedId?: string | null;
		failedIds?: string[];
		pulseIds?: string[];
		criticalIds?: string[];
		decisionIds?: string[];
		/** Decision graphs keep their iteration columns; execution graphs
		 * use the denser compact grid. */
		layout?: 'compact' | 'columns';
		onselect?: (id: string) => void;
		onopenfull?: () => void;
		class?: string;
	}

	let {
		nodes,
		edges,
		selectedId = null,
		failedIds = [],
		pulseIds = [],
		criticalIds = [],
		decisionIds = [],
		layout = 'compact',
		onselect,
		onopenfull,
		class: className = '',
	}: Props = $props();

	const NODE_W = 120;
	const TITLE_W = 160;
	const NODE_H = 40;
	const PAD = 44;

	const TONE_STYLE: Record<StatusTone, string> = {
		success: 'fill-success/20 stroke-success',
		danger: 'fill-destructive/20 stroke-destructive',
		running: 'fill-running/20 stroke-running',
		warning: 'fill-warning/20 stroke-warning',
		info: 'fill-info/20 stroke-info',
		neutral: 'fill-card stroke-border',
	};

	const positions = $derived(
		layout === 'columns' ? columnPositions(nodes, edges) : compactPositions(nodes, edges, 4),
	);

	const bounds = $derived.by(() => {
		if (nodes.length === 0) return { x: 0, y: 0, w: 1, h: 1 };
		let minX = Number.POSITIVE_INFINITY;
		let minY = Number.POSITIVE_INFINITY;
		let maxX = Number.NEGATIVE_INFINITY;
		let maxY = Number.NEGATIVE_INFINITY;
		for (const node of nodes) {
			const point = positions.get(node.id);
			if (!point) continue;
			const width = node.kind === 'group' ? TITLE_W : NODE_W;
			minX = Math.min(minX, point.x - width / 2);
			minY = Math.min(minY, point.y - NODE_H / 2);
			maxX = Math.max(maxX, point.x + width / 2);
			maxY = Math.max(maxY, point.y + NODE_H / 2 + 20);
		}
		if (!Number.isFinite(minX)) return { x: 0, y: 0, w: 1, h: 1 };
		return {
			x: minX - PAD,
			y: minY - PAD,
			w: Math.max(1, maxX - minX + PAD * 2),
			h: Math.max(1, maxY - minY + PAD * 2),
		};
	});

	const viewBox = $derived(`${bounds.x} ${bounds.y} ${bounds.w} ${bounds.h}`);

	function nodeTone(node: DisplayNode): StatusTone {
		if (failedIds.includes(node.id)) return 'danger';
		if (pulseIds.includes(node.id)) return 'running';
		return statusTone(node.status);
	}

	function truncate(label: string, max: number): string {
		const text = label.trim();
		return text.length > max ? `${text.slice(0, max - 1)}…` : text;
	}

	function select(id: string): void {
		onselect?.(id);
	}
</script>

<div class={cn('flex min-h-0 flex-col gap-2', className)}>
	<div class="flex items-center justify-between gap-2">
		<span class="text-micro text-muted-foreground">
			{t('domain.graph.overviewCounts', { nodes: nodes.length, edges: edges.length })}
		</span>
		{#if onopenfull}
			<Button variant="outline" size="sm" onclick={() => onopenfull?.()}>
				<Icon name="maximize" size={12} />
				{t('domain.graph.openFullGraph')}
			</Button>
		{/if}
	</div>
	<div class="min-h-0 overflow-hidden rounded-lg border border-border bg-muted/30">
		<svg
			{viewBox}
			class="block h-64 w-full"
			preserveAspectRatio="xMidYMid meet"
			role="img"
			aria-label={t('domain.graph.overview')}
		>
			{#each edges as edge (edge.id)}
				{@const source = positions.get(edge.source)}
				{@const target = positions.get(edge.target)}
				{#if source && target}
					<line
						x1={source.x}
						y1={source.y}
						x2={target.x}
						y2={target.y}
						class="stroke-border"
						stroke-width="1"
						vector-effect="non-scaling-stroke"
					/>
				{/if}
			{/each}
			{#each nodes as node (node.id)}
				{@const point = positions.get(node.id)}
				{#if point}
					{@const width = node.kind === 'group' ? TITLE_W : NODE_W}
					{@const selected = selectedId === node.id}
					<g
						role="button"
						tabindex="0"
						aria-label={node.label || node.id}
						aria-pressed={selected}
						class="cursor-pointer"
						onclick={() => select(node.id)}
						onkeydown={(event) => {
							if (event.key === 'Enter' || event.key === ' ') {
								event.preventDefault();
								select(node.id);
							}
						}}
					>
						<title>{node.label || node.id}</title>
						<rect
							x={point.x - width / 2}
							y={point.y - NODE_H / 2}
							width={width}
							height={NODE_H}
							rx="6"
							class={cn(
								TONE_STYLE[nodeTone(node)],
								criticalIds.includes(node.id) && 'stroke-warning',
							)}
							style:stroke={selected ? 'hsl(var(--ring))' : undefined}
							stroke-width={selected ? 3 : 1.5}
							stroke-dasharray={decisionIds.includes(node.id) ? '4 3' : undefined}
							vector-effect="non-scaling-stroke"
						/>
						{#if selected || nodes.length <= 30}
							<text
								x={point.x}
								y={point.y + NODE_H / 2 + 16}
								text-anchor="middle"
								font-size="15"
								class="fill-foreground"
							>
								{truncate(node.label || node.id, 18)}
							</text>
						{/if}
					</g>
				{/if}
			{/each}
		</svg>
	</div>
	{#if nodes.length === 0}
		<p class="text-caption text-muted-foreground">{t('domain.graph.noDataTitle')}</p>
	{/if}
</div>
