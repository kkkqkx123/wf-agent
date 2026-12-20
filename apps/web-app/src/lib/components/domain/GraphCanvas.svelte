<script lang="ts" module>
	export type * from '#lib/graph/canvas-model';
</script>

<script lang="ts">
	import { onMount } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import { browser } from '$app/env';
	import type { Core, ElementDefinition, NodeSingular } from 'cytoscape';
	import { pushOverlapped } from '#lib/graph/layout';
	import type {
		DisplayEdge,
		DisplayNode,
		GraphLayoutKind,
		GraphPreset,
	} from '#lib/graph/display-model';
	import { buildElementDefs, rankEdgeIds } from '#lib/graph/canvas-elements';
	import {
		canvasLayoutOptions,
		presetPositions as presetPositionsFor,
	} from '#lib/graph/canvas-layout';
	import { describeConnectRejection, isConnectValid } from '#lib/graph/canvas-connect';
	import { roundPosition, titleDragMoves } from '#lib/graph/canvas-drag';
	import {
		computeMiniOverview,
		MINIMAP_AUTO_THRESHOLD,
		MINI_H,
		MINI_W,
		miniPointerToWorld,
		projectToMini,
	} from '#lib/graph/canvas-minimap';
	import { HoverTip } from '#lib/graph/canvas-tooltip.svelte';
	import { nodePorts } from '#lib/graph/node-kind';
	import { renderKind } from '#lib/graph/display-model';
	import type {
		CanvasContext,
		CanvasMove,
		CanvasPosition,
		ConnectDrag,
		ConnectSpot,
		MiniOverview,
		PresenceCursor,
	} from '#lib/graph/canvas-model';
	import {
		canvasCameraDuration,
		canvasZoomCompensation,
		resolveCanvasStylesheet,
	} from '#lib/graph/canvas-style';
	import { isGroupTitleId, type GroupTitle } from '#lib/graph/group-view';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		nodes: DisplayNode[];
		edges: DisplayEdge[];
		preset: GraphPreset;
		layout?: GraphLayoutKind;
		selectedId?: string | null;
		highlightIds?: string[];
		/** Node ids carrying server validation problems. */
		problemIds?: string[];
		/** Nodes currently running; rendered with an emphasized border. */
		pulseIds?: string[];
		/** Failed nodes; rendered with a solid failure border. The running
		 * pulse keeps precedence on the current node. */
		failedIds?: string[];
		/** Nodes on the critical path; rendered with a gold border. */
		criticalIds?: string[];
		/** Slow-node heat tier by node id (1-3); shape never changes. */
		heatTierById?: Record<string, number>;
		/** Decision points; rendered with a distinct dashed outline. */
		decisionIds?: string[];
		/** Hover text by node id (slow-node duration, decision branches).
		 * Same information the selected card shows; the canvas only
		 * surfaces it on hover. */
		tooltipLabels?: Record<string, string>;
		/** Position overrides (edit store); unset nodes use the preset layout. */
		positions?: Record<string, CanvasPosition>;
		/** Controlled edit mode: no auto layout, gestures emit intents. */
		editMode?: boolean;
		edgeLabelLimit?: number;
		/** Height class for the canvas container (mini maps use h-56). */
		heightClass?: string;
		class?: string;
		/** Collapsed group ids; members are already folded out by the caller. */
		collapsedIds?: string[];
		/** Hidden member ids behind collapsed titles; never valid endpoints. */
		hiddenIds?: string[];
		/** Pre-cap group titles for collapsed-drag member math. */
		groupTitles?: Record<string, GroupTitle>;
		/** Minimap visibility: auto shows it only on large graphs. */
		minimap?: 'auto' | 'on' | 'off';
		/** Remote cursors, in CSS pixels relative to the canvas wrapper. */
		presence?: PresenceCursor[];
		/** Local pointer position, in the same coordinate space. */
		oncursormove?: (position: CanvasPosition) => void;
		onselect?: (id: string) => void;
		onexpand?: (id: string) => void;
		onboxselect?: (ids: string[]) => void;
		onmovenode?: (id: string, position: CanvasPosition) => void;
		/** View-mode drag report; when set, nodes stay draggable outside edit mode. */
		onviewmove?: (id: string, position: CanvasPosition) => void;
		/** Batched move for group drags; undoes in a single step. */
		ongroupmove?: (moves: CanvasMove[]) => void;
		/** Right-click context, positioned in client coordinates. */
		oncontext?: (info: CanvasContext) => void;
		onbackgrounddoubleclick?: (position: CanvasPosition, client?: { x: number; y: number }) => void;
		onconnect?: (source: string, target: string) => void;
		/** Rejected connect attempt with a human-readable reason. */
		onconnectreject?: (reason: string) => void;
	}

	let {
		nodes,
		edges,
		preset,
		layout = 'layered',
		selectedId = null,
		highlightIds = [],
		problemIds = [],
		pulseIds = [],
		failedIds = [],
		criticalIds = [],
		heatTierById = {},
		decisionIds = [],
		tooltipLabels = {},
		positions = undefined,
		editMode = false,
		edgeLabelLimit = 60,
		heightClass = 'h-96',
		class: className = '',
		collapsedIds = [],
		hiddenIds = [],
		groupTitles = {},
		minimap = 'auto',
		presence = [],
		oncursormove,
		onselect,
		onexpand,
		onboxselect,
		onmovenode,
		onviewmove,
		ongroupmove,
		oncontext,
		onbackgrounddoubleclick,
		onconnect,
		onconnectreject,
	}: Props = $props();

	let wrapper: HTMLDivElement | null = $state(null);
	let container: HTMLDivElement | null = $state(null);
	let cy: Core | null = $state(null);
	let ready = $state(false);
	let themeTick = $state(0);
	let themeObserver: MutationObserver | null = null;
	let empty = $derived(nodes.length === 0);
	// Zoomed-out canvases hide non-essential edge labels; the flag only
	// flips when crossing the threshold so zoom gestures stay cheap.
	let zoomedOut = $state(false);
	// Live zoom level drives the compensation variable; ring widths are
	// reapplied on settle so selection stays legible at any scale.
	let zoomLevel = $state(1);
	const zoomCompensation = $derived(canvasZoomCompensation(zoomLevel));
	let hover = new HoverTip();
	const hoverTip = $derived(hover.current);

	function clearHoverTip(): void {
		hover.clear();
	}

	function requestHoverTip(id: string, clientX: number, clientY: number): void {
		hover.request(id, clientX, clientY, tooltipLabels, wrapper?.getBoundingClientRect() ?? null);
	}

	function reportCursorMove(event: PointerEvent): void {
		if (!oncursormove) return;
		const rect = wrapper?.getBoundingClientRect();
		if (!rect) return;
		oncursormove({
			x: event.clientX - rect.left,
			y: event.clientY - rect.top,
		});
	}

	const highlight = $derived(new Set(highlightIds));
	const problems = $derived(new Set(problemIds));
	const pulses = $derived(new Set(pulseIds));
	const failed = $derived(new Set(failedIds));
	const criticals = $derived(new Set(criticalIds));
	const decisions = $derived(new Set(decisionIds));
	// Backend kind per node, used for port-type connection validation.
	const kindById = $derived(new Map(nodes.map((node) => [node.id, node.kind])));
	const collapsed = $derived(new Set(collapsedIds));
	// Latest props for gesture handlers registered once on mount. Derived
	// values stay current without snapshot effects.
	const selectedSnapshot = $derived(selectedId);
	const editSnapshot = $derived(editMode);
	const connectHandler = $derived(onconnect);
	const connectRejectHandler = $derived(onconnectreject);
	const selectHandler = $derived(onselect);
	const expandHandler = $derived(onexpand);
	// Snapshots for gesture handlers registered once on mount.
	const positionsSnapshot = $derived(positions);
	const groupTitlesSnapshot = $derived(groupTitles);
	const hiddenSnapshot = $derived(new Set(hiddenIds));
	const groupMoveHandler = $derived(ongroupmove);
	const moveHandler = $derived(onmovenode);
	const viewMoveHandler = $derived(onviewmove);
	const contextHandler = $derived(oncontext);
	const grabStart = new SvelteMap<string, CanvasPosition>();

	let overview = $state<MiniOverview | null>(null);
	let miniDrag = $state(false);
	let lastMiniRefresh = 0;

	const showMinimap = $derived(
		minimap === 'on' || (minimap === 'auto' && nodes.length >= MINIMAP_AUTO_THRESHOLD),
	);

	/**
	 * Snapshot node dots, group outlines plus the viewport for the minimap.
	 * Structure only: execution colors stay on the main canvas so hot
	 * updates never redraw the overview.
	 */
	function refreshOverview(): void {
		const core = cy;
		if (!core || !showMinimap) {
			if (overview) overview = null;
			return;
		}
		const labelById = new Map(nodes.map((node) => [node.id, node.label]));
		const items: Array<{ id: string; x: number; y: number; label?: string }> = [];
		core
			.nodes()
			.filter((node) => !node.isParent())
			.forEach((node) => {
				const position = node.position();
				const id = node.id() as string;
				items.push({ id, x: position.x, y: position.y, label: labelById.get(id) ?? id });
			});
		const boxes: Array<{
			id: string;
			x1: number;
			y1: number;
			x2: number;
			y2: number;
		}> = [];
		core
			.nodes()
			.filter((node) => node.isParent())
			.forEach((parent) => {
				let x1 = Number.POSITIVE_INFINITY;
				let y1 = Number.POSITIVE_INFINITY;
				let x2 = Number.NEGATIVE_INFINITY;
				let y2 = Number.NEGATIVE_INFINITY;
				let count = 0;
				parent.children().forEach((child) => {
					const position = child.position();
					x1 = Math.min(x1, position.x);
					y1 = Math.min(y1, position.y);
					x2 = Math.max(x2, position.x);
					y2 = Math.max(y2, position.y);
					count += 1;
				});
				if (count === 0) return;
				const pad = 30;
				boxes.push({
					id: parent.id(),
					x1: x1 - pad,
					y1: y1 - pad,
					x2: x2 + pad,
					y2: y2 + pad,
				});
			});
		core
			.nodes()
			.filter((node) => !node.isParent() && (node.id() as string).startsWith('group:'))
			.forEach((title) => {
				const position = title.position();
				boxes.push({
					id: title.id(),
					x1: position.x - 80,
					y1: position.y - 20,
					x2: position.x + 80,
					y2: position.y + 20,
				});
			});
		const extent = core.extent();
		overview = computeMiniOverview(items, boxes, extent);
	}

	function requestMiniRefresh(): void {
		const now = Date.now();
		if (now - lastMiniRefresh < 150) return;
		lastMiniRefresh = now;
		refreshOverview();
	}

	function miniXY(x: number, y: number): { x: number; y: number } {
		const bounds = overview?.bounds;
		if (!bounds) return { x: 0, y: 0 };
		return projectToMini(x, y, bounds);
	}

	/** Greedy label placement for the minimap: important nodes first, then
	 * the rest, skipping any label whose box would overlap an already placed one. */
	const miniLabels = $derived.by(() => {
		if (!overview) return [];
		const priority = (id: string): number =>
			id === selectedId ? 0 : failedIds.includes(id) ? 1 : pulseIds.includes(id) ? 2 : 3;
		const items = [...overview.items].sort((a, b) => {
			const rank = priority(a.id) - priority(b.id);
			return rank !== 0 ? rank : a.id < b.id ? -1 : 1;
		});
		const boxes: Array<{ x: number; y: number; w: number; h: number; text: string }> = [];
		for (const item of items) {
			const label = (item.label ?? item.id).trim();
			if (!label) continue;
			const text = label.length > 14 ? `${label.slice(0, 13)}…` : label;
			const point = miniXY(item.x, item.y);
			const w = text.length * 3.4;
			const h = 7;
			const x = Math.max(1, Math.min(MINI_W - w - 1, point.x - w / 2));
			const y = Math.max(1, Math.min(MINI_H - h - 1, point.y - h - 1));
			if (
				boxes.some(
					(box) => x < box.x + box.w && x + w > box.x && y < box.y + box.h && y + h > box.y,
				)
			) {
				continue;
			}
			boxes.push({ x, y, w, h, text });
		}
		return boxes;
	});

	function miniPoint(event: PointerEvent): { x: number; y: number } {
		const svg = event.currentTarget as SVGSVGElement;
		const rect = svg.getBoundingClientRect();
		return miniPointerToWorld(event.clientX, event.clientY, rect, overview?.bounds);
	}

	function onMiniDown(event: PointerEvent): void {
		if (!overview) return;
		miniDrag = true;
		(event.currentTarget as Element).setPointerCapture(event.pointerId);
		const point = miniPoint(event);
		panTo(point.x, point.y);
	}

	function onMiniMove(event: PointerEvent): void {
		if (!miniDrag || !overview) return;
		const point = miniPoint(event);
		panTo(point.x, point.y);
	}

	function onMiniUp(): void {
		miniDrag = false;
	}

	let hotspots = $state<ConnectSpot[]>([]);
	let connectDrag = $state<ConnectDrag | null>(null);

	/** Hotspot dots at node edges; edit mode only, hidden while connecting. */
	function refreshHotspots(): void {
		const core = cy;
		if (!core || !editSnapshot || connectDrag) {
			if (hotspots.length > 0) hotspots = [];
			return;
		}
		const zoom = core.zoom();
		const spots: ConnectSpot[] = [];
		core
			.nodes()
			.filter((node) => {
				if (node.isParent()) return false;
				const id = node.id() as string;
				if (isGroupTitleId(id)) return false;
				if (hiddenSnapshot.has(id)) return false;
				return true;
			})
			.forEach((node) => {
				const id = node.id() as string;
				const rendered = node.renderedPosition();
				if (!rendered) return;
				const kind = kindById.get(id) ?? '';
				const ports = nodePorts(kind);
				const halfW = (node.width() * zoom) / 2;
				const halfH = (node.height() * zoom) / 2;
				const branch = renderKind(kind) === 'decision';
				if (ports.acceptsInput) {
					spots.push({
						id,
						x: rendered.x - halfW,
						y: rendered.y,
						port: 'input',
						enabled: true,
					});
				}
				if (ports.emitsOutput && !branch) {
					spots.push({
						id,
						x: rendered.x + halfW,
						y: rendered.y,
						port: 'output',
						enabled: true,
					});
				}
				if (branch && ports.emitsOutput) {
					spots.push({
						id,
						x: rendered.x + halfW,
						y: rendered.y - halfH / 2,
						port: 'output',
						enabled: true,
					});
					spots.push({
						id,
						x: rendered.x + halfW,
						y: rendered.y + halfH / 2,
						port: 'branch',
						enabled: true,
					});
				}
				if (!ports.acceptsInput && !ports.emitsOutput) {
					spots.push({
						id,
						x: rendered.x + halfW,
						y: rendered.y,
						port: 'output',
						enabled: false,
					});
				}
			});
		hotspots = spots;
	}

	function connectRejectReason(
		source: string,
		target: string,
		sourcePort?: string | null,
		targetPort: string | null = 'input',
	): string | null {
		return describeConnectRejection({
			editMode: editSnapshot,
			source,
			target,
			edges,
			hiddenIds: hiddenSnapshot,
			sourceKind: kindById.get(source) ?? '',
			targetKind: kindById.get(target) ?? '',
			sourcePort: sourcePort ?? null,
			// Drags land on the node body, which is the input port; the
			// hotspot model only starts links from output/branch ports.
			targetPort,
		});
	}

	function connectValid(
		source: string,
		target: string,
		sourcePort?: string | null,
		targetPort: string | null = 'input',
	): boolean {
		return isConnectValid({
			editMode: editSnapshot,
			source,
			target,
			edges,
			hiddenIds: hiddenSnapshot,
			sourceKind: kindById.get(source) ?? '',
			targetKind: kindById.get(target) ?? '',
			sourcePort: sourcePort ?? null,
			targetPort,
		});
	}

	function nodeAtPoint(px: number, py: number): string | null {
		const core = cy;
		if (!core) return null;
		const zoom = core.zoom();
		const hit = core
			.nodes()
			.filter((node) => {
				if (node.isParent()) return false;
				const rendered = node.renderedPosition();
				if (!rendered) return false;
				const halfW = (node.width() * zoom) / 2 + 8;
				const halfH = (node.height() * zoom) / 2 + 8;
				return Math.abs(px - rendered.x) <= halfW && Math.abs(py - rendered.y) <= halfH;
			})
			.first();
		return hit.empty() ? null : (hit.id() as string);
	}

	function paintConnectTarget(previous: string | null, next: string | null): void {
		const core = cy;
		if (!core || previous === next) return;
		if (previous) {
			core.getElementById(previous).removeClass('connect-ok connect-bad');
		}
		if (next && connectDrag) {
			core
				.getElementById(next)
				.addClass(
					connectValid(connectDrag.source, next, connectDrag.sourcePort)
						? 'connect-ok'
						: 'connect-bad',
				);
		}
	}

	function setNodesGrabbable(enabled: boolean): void {
		const core = cy;
		if (!core) return;
		if (enabled && (editSnapshot || viewMoveHandler)) {
			core.autoungrabify(false);
			core.nodes().grabify();
		} else {
			core.nodes().ungrabify();
			core.autoungrabify(true);
		}
	}

	function endConnectDrag(commit: boolean): void {
		window.removeEventListener('pointermove', onConnectMove);
		window.removeEventListener('pointerup', onConnectUp);
		window.removeEventListener('keydown', onConnectKey);
		const drag = connectDrag;
		connectDrag = null;
		const core = cy;
		if (core) core.elements().removeClass('connect-ok connect-bad');
		setNodesGrabbable(true);
		refreshHotspots();
		if (!commit || !drag || !drag.target) return;
		const reason = connectRejectReason(drag.source, drag.target, drag.sourcePort);
		if (reason === null) {
			connectHandler?.(drag.source, drag.target);
		} else if (reason !== 'Edge already exists.') {
			connectRejectHandler?.(reason);
		}
	}

	function onConnectMove(event: PointerEvent): void {
		const drag = connectDrag;
		if (!drag || !wrapper) return;
		const rect = wrapper.getBoundingClientRect();
		const px = event.clientX - rect.left;
		const py = event.clientY - rect.top;
		const target = nodeAtPoint(px, py);
		paintConnectTarget(drag.target, target);
		connectDrag = { ...drag, px, py, target };
	}

	function onConnectUp(): void {
		endConnectDrag(true);
	}

	function onConnectKey(event: KeyboardEvent): void {
		if (event.key === 'Escape') endConnectDrag(false);
	}

	function startConnect(event: PointerEvent, spot: ConnectSpot): void {
		event.preventDefault();
		event.stopPropagation();
		if (!editSnapshot) {
			connectRejectHandler?.(t('domain.canvas.readOnlyConnect'));
			return;
		}
		if (hiddenSnapshot.has(spot.id) || isGroupTitleId(spot.id)) {
			connectRejectHandler?.(t('domain.canvas.hiddenCannotConnect'));
			return;
		}
		if (spot.port === 'input') {
			connectRejectHandler?.('Connections start from an output port');
			return;
		}
		endConnectDrag(false);
		connectDrag = {
			source: spot.id,
			sourcePort: spot.port,
			sx: spot.x,
			sy: spot.y,
			px: spot.x,
			py: spot.y,
			target: null,
		};
		setNodesGrabbable(false);
		refreshHotspots();
		window.addEventListener('pointermove', onConnectMove);
		window.addEventListener('pointerup', onConnectUp);
		window.addEventListener('keydown', onConnectKey);
	}

	function presetPositions(): Record<string, { x: number; y: number }> {
		return presetPositionsFor(nodes, edges, layout);
	}

	function elementDefs(): ElementDefinition[] {
		return buildElementDefs({
			nodes,
			edges,
			preset,
			positions,
			computed: presetPositions(),
			collapsed,
			highlight,
			problems,
			pulses,
			failed,
			criticals,
			decisions,
			heatTierById,
			selectedId,
			groupTitles,
			edgeLabelLimit,
			zoomedOut,
			rankedEdgeIds: rankedEdgeIds(),
		});
	}

	const rankedCache = new SvelteMap<string, Set<string>>();

	function rankedEdgeIds(): Set<string> {
		const key = `${edges.length}:${edgeLabelLimit}:${selectedId ?? ''}:${[...highlight].sort().join(',')}`;
		const cached = rankedCache.get(key);
		if (cached) return cached;
		const ranked = rankEdgeIds(edges, edgeLabelLimit, selectedId, highlight);
		rankedCache.clear();
		rankedCache.set(key, ranked);
		return ranked;
	}

	function layoutOptions(): Record<string, unknown> {
		return canvasLayoutOptions();
	}

	function syncElements(): void {
		if (!cy) return;
		const defs = elementDefs();
		const wanted = new SvelteMap(defs.map((def) => [def.data.id as string, def]));
		cy.batch(() => {
			if (!cy) return;
			cy.elements().forEach((element) => {
				const id = element.id();
				const def = wanted.get(id);
				if (!def) {
					element.remove();
					return;
				}
				element.data({ ...element.data(), ...def.data });
				// Compound parents are sized by their children; only
				// childless nodes take explicit positions. Parent links only
				// change across remove/add cycles, so presence is enough.
				if (element.isNode() && element.isChildless()) {
					const parent = (def.data as { parent?: string }).parent;
					const hasParent = !element.parent().empty();
					if (parent && !hasParent) {
						element.move({ parent });
					} else if (!parent && hasParent) {
						element.move({ parent: null });
					}
				}
				const classes = (def.classes ?? '') as string;
				element.classes(classes);
				if (def.position && element.isNode() && element.isChildless()) {
					element.position(def.position);
				}
				wanted.delete(id);
			});
			if (wanted.size > 0) {
				cy.add([...wanted.values()]);
			}
		});
	}

	function runLayout(): void {
		if (!cy) return;
		cy.layout(layoutOptions() as never).run();
	}

	// Set when relayout runs in edit mode; consumed on layoutstop so the
	// rearranged positions persist as a single undoable store update.
	let pendingLayoutCommit = false;

	export function zoomIn(): void {
		if (!cy) return;
		const extent = cy.extent();
		cy.zoom({
			level: Math.min(cy.zoom() * 1.25, 4),
			renderedPosition: {
				x: (extent.x1 + extent.x2) / 2,
				y: (extent.y1 + extent.y2) / 2,
			},
		});
	}

	export function zoomOut(): void {
		if (!cy) return;
		const extent = cy.extent();
		cy.zoom({
			level: Math.max(cy.zoom() / 1.25, 0.2),
			renderedPosition: {
				x: (extent.x1 + extent.x2) / 2,
				y: (extent.y1 + extent.y2) / 2,
			},
		});
	}

	export function fit(): void {
		cy?.fit(undefined, 30);
	}

	export function zoomTo(id: string): void {
		const core = cy;
		if (!core) return;
		const target = core.getElementById(id);
		if (target.empty() || !target.isNode()) return;
		void core.animate(
			{ center: { eles: target }, zoom: Math.max(core.zoom(), 1.2) },
			{ duration: canvasCameraDuration(250) },
		);
	}

	export function fitTo(ids: string[]): void {
		const core = cy;
		if (!core || ids.length === 0) return;
		const eles = core.collection();
		for (const id of ids) {
			const found = core.getElementById(id);
			if (!found.empty()) eles.merge(found);
		}
		if (eles.empty()) return;
		core.fit(eles, 40);
	}

	export function panTo(x: number, y: number): void {
		if (!cy || !container) return;
		const zoom = cy.zoom();
		void cy.animate(
			{
				pan: {
					x: container.clientWidth / 2 - x * zoom,
					y: container.clientHeight / 2 - y * zoom,
				},
			},
			{ duration: canvasCameraDuration(200) },
		);
	}

	/** Select every non-box node (shortcut delete workflow). */
	export function selectAll(): void {
		cy?.nodes()
			.filter((node) => !node.isParent())
			.select();
	}

	export function relayout(): void {
		// In edit mode the rearranged positions flow back to the store as
		// one history entry; elsewhere the layout is purely visual.
		pendingLayoutCommit = editSnapshot && !!groupMoveHandler;
		runLayout();
	}

	/** Model coordinates at the centre of the visible viewport. */
	export function viewportCenter(): CanvasPosition | null {
		const core = cy;
		if (!core || !container) return null;
		const zoom = core.zoom();
		const pan = core.pan();
		return {
			x: Math.round((container.clientWidth / 2 - pan.x) / zoom),
			y: Math.round((container.clientHeight / 2 - pan.y) / zoom),
		};
	}

	/** Ids currently selected on the canvas (edit toolbar delete). */
	export function selectedNodeIds(): string[] {
		const boxed =
			cy
				?.nodes(':selected')
				.filter((node) => !node.isParent())
				.map((node) => node.id() as string) ?? [];
		if (boxed.length > 0) return boxed;
		// A selected edge owns the selection until the user taps a node or
		// the background; the prop fallback must not resurrect a node on
		// top of it, or Delete would remove the wrong element.
		if ((cy?.edges(':selected').length ?? 0) > 0) return [];
		return selectedId ? [selectedId] : [];
	}

	/** Ids of currently selected edges (Delete key / context menu path). */
	export function selectedEdgeIds(): string[] {
		return cy?.edges(':selected').map((edge) => edge.id() as string) ?? [];
	}

	export function exportPng(): boolean {
		if (!cy) return false;
		try {
			const blob = cy.png({ output: 'blob', full: true, scale: 2 }) as Blob;
			const url = URL.createObjectURL(blob);
			const anchor = document.createElement('a');
			anchor.href = url;
			anchor.download = 'graph.png';
			anchor.click();
			setTimeout(() => URL.revokeObjectURL(url), 1000);
			return true;
		} catch {
			return false;
		}
	}

	let lastTap: { id: string; at: number } | null = null;

	onMount(() => {
		if (!browser || !container) return;
		let cancelled = false;
		let instance: Core | null = null;
		void (async () => {
			const { default: cytoscape } = await import('cytoscape');
			if (cancelled || !container) return;
			instance = cytoscape({
				container,
				elements: elementDefs(),
				layout: layoutOptions() as never,
				minZoom: 0.2,
				maxZoom: 4,
				boxSelectionEnabled: true,
				style: resolveCanvasStylesheet(1),
			});
			function livePositions(): Record<string, CanvasPosition> {
				const core = cy;
				const table: Record<string, CanvasPosition> = {};
				if (core) {
					core
						.nodes()
						.filter((node) => !node.isParent())
						.forEach((node) => {
							table[node.id() as string] = roundPosition(node.position() as CanvasPosition);
						});
				}
				return { ...(positionsSnapshot ?? {}), ...table };
			}

			function withPushes(moves: CanvasMove[]): CanvasMove[] {
				if (moves.length === 0) return moves;
				const pushed = pushOverlapped(moves, livePositions());
				if (pushed.length === 0) return moves;
				const seen = new Set(moves.map((move) => move.id));
				const extra = pushed.filter((move) => !seen.has(move.id));
				return [...moves, ...extra];
			}

			instance.on('tap', 'node', (event) => {
				clearHoverTip();
				const id = event.target.id() as string;
				if (connectDrag) return;
				if (editSnapshot) {
					const original = (event as unknown as { originalEvent?: MouseEvent }).originalEvent;
					const from = selectedSnapshot;
					if (original?.shiftKey && from && from !== id) {
						const reason = connectRejectReason(from, id);
						if (reason === null) {
							connectHandler?.(from, id);
							return;
						}
						if (reason !== 'Edge already exists.') {
							connectRejectHandler?.(reason);
						} else {
							return;
						}
					}
				}
				const now = Date.now();
				if (lastTap && lastTap.id === id && now - lastTap.at < 350) {
					lastTap = null;
					expandHandler?.(id);
					return;
				}
				lastTap = { id, at: now };
				selectHandler?.(id);
			});
			// Edit intents: the canvas never mutates business state itself,
			// it only reports what the user did back to the edit store.
			// Tapping an edge selects it; deletion goes through the Delete
			// key and the edge context menu, never a bare click.
			instance.on('tap', 'edge', (event) => {
				if (!editMode) return;
				if (connectDrag) return;
				event.target.select();
			});
			instance.on('grab', 'node', (event) => {
				clearHoverTip();
				const target = event.target;
				grabStart.set(target.id() as string, roundPosition(target.position() as CanvasPosition));
			});
			instance.on('dragfree', 'node', (event) => {
				requestMiniRefresh();
				refreshHotspots();
				if (!editMode) {
					// View-mode drag: layout persistence owns the position, the
					// canvas stays a pure renderer.
					const target = event.target;
					const id = target.id() as string;
					if (viewMoveHandler && !isGroupTitleId(id) && !id.startsWith('groupbox:')) {
						viewMoveHandler(id, roundPosition(target.position() as CanvasPosition));
					}
					return;
				}
				const target = event.target;
				const id = target.id() as string;
				const position = roundPosition(target.position() as CanvasPosition);
				if (isGroupTitleId(id)) {
					groupMoveHandler?.(
						withPushes(
							titleDragMoves(id, position, grabStart, positionsSnapshot, groupTitlesSnapshot),
						),
					);
					return;
				}
				if (id.startsWith('groupbox:')) {
					// A group box moves as one unit; report every member so
					// the store persists the drag as a single history entry.
					const moves: CanvasMove[] = [];
					target.children().forEach((child: NodeSingular) => {
						moves.push({
							id: child.id() as string,
							position: roundPosition(child.position() as CanvasPosition),
						});
					});
					if (moves.length > 0) {
						groupMoveHandler?.(withPushes(moves));
						return;
					}
				}
				// Expanded members move alone; pushed neighbors join the same
				// batched move so overlap resolution undoes atomically.
				const single: CanvasMove[] = [{ id, position }];
				const combined = withPushes(single);
				if (combined.length > 1) {
					groupMoveHandler?.(combined);
					return;
				}
				moveHandler?.(id, position);
			});
			instance.on('dblclick', (event) => {
				if (!editMode) return;
				if (event.target !== instance) return;
				const position = (event as unknown as { position: CanvasPosition }).position;
				const original = (event as unknown as { originalEvent?: MouseEvent }).originalEvent;
				onbackgrounddoubleclick?.(
					{
						x: Math.round(position.x),
						y: Math.round(position.y),
					},
					original ? { x: original.clientX, y: original.clientY } : undefined,
				);
			});
			instance.on('mouseover', 'node', (event) => {
				const original = (event as unknown as { originalEvent?: MouseEvent }).originalEvent;
				requestHoverTip(
					event.target.id() as string,
					original?.clientX ?? 0,
					original?.clientY ?? 0,
				);
			});
			instance.on('mouseout', 'node', () => {
				clearHoverTip();
			});
			const core = instance;
			core.on('zoom', () => {
				clearHoverTip();
				const level = core.zoom();
				zoomLevel = level;
				wrapper?.style.setProperty(
					'--canvas-zoom-compensation',
					String(canvasZoomCompensation(level)),
				);
				const out = level < 0.6;
				if (out !== zoomedOut) zoomedOut = out;
				try {
					core
						.style()
						.selector('node.selected')
						.style({
							'border-width': 3 * canvasZoomCompensation(level),
						})
						.selector('node.running')
						.style({
							'border-width': 3 * canvasZoomCompensation(level),
						})
						.update();
				} catch {
					// Style updates race instance teardown; safe to ignore.
				}
				requestMiniRefresh();
				refreshHotspots();
			});
			core.on('pan', () => {
				clearHoverTip();
				requestMiniRefresh();
				refreshHotspots();
			});
			core.on('layoutstop', () => {
				refreshOverview();
				refreshHotspots();
				if (pendingLayoutCommit) {
					pendingLayoutCommit = false;
					const moves: CanvasMove[] = [];
					core
						.nodes()
						.filter((node) => !node.isParent())
						.forEach((node) => {
							moves.push({
								id: node.id() as string,
								position: roundPosition(node.position() as CanvasPosition),
							});
						});
					if (moves.length > 0) groupMoveHandler?.(moves);
				}
			});
			core.on('cxttap', (event) => {
				const original = (event as unknown as { originalEvent?: MouseEvent }).originalEvent;
				const info = {
					x: original?.clientX ?? 0,
					y: original?.clientY ?? 0,
				};
				const target = event.target as unknown as {
					id?: () => unknown;
					isEdge?: () => boolean;
				};
				if (target === instance || typeof target?.id !== 'function') {
					contextHandler?.({ kind: 'blank', id: null, ...info });
					return;
				}
				const id = target.id() as string;
				if (id.startsWith('groupbox:')) {
					contextHandler?.({ kind: 'blank', id: null, ...info });
					return;
				}
				contextHandler?.({
					kind: target.isEdge?.() ? 'edge' : 'node',
					id,
					...info,
				});
			});
			core.on('boxend', () => {
				const ids = core.$('node:selected').map((node) => node.id());
				if (ids.length > 0) onboxselect?.(ids);
			});
			cy = instance;
			ready = true;
			// Theme changes swap semantic tokens under the canvas, so the
			// resolved stylesheet and the themed element colors reapply.
			themeObserver = new MutationObserver(() => {
				if (cancelled) return;
				themeTick += 1;
				try {
					cy?.style(resolveCanvasStylesheet(zoomLevel)).update();
				} catch {
					// A destroyed instance has no style to update.
				}
			});
			themeObserver.observe(document.documentElement, {
				attributes: true,
				attributeFilter: ['class', 'style'],
			});
		})();
		return () => {
			cancelled = true;
			clearHoverTip();
			themeObserver?.disconnect();
			themeObserver = null;
			instance?.destroy();
			cy = null;
		};
	});

	$effect(() => {
		if (!ready) return;
		void nodes;
		void edges;
		void selectedId;
		void highlightIds;
		void problemIds;
		void pulseIds;
		void failedIds;
		void criticalIds;
		void heatTierById;
		void decisionIds;
		void positions;
		void collapsedIds;
		void hiddenIds;
		void groupTitles;
		void preset;
		void edgeLabelLimit;
		void zoomedOut;
		void showMinimap;
		void themeTick;
		syncElements();
		refreshOverview();
		refreshHotspots();
	});

	$effect(() => {
		if (!ready || !cy) return;
		void editMode;
		if (connectDrag) return;
		if (editMode || viewMoveHandler) {
			cy.autoungrabify(false);
			cy.nodes().grabify();
		} else {
			cy.nodes().ungrabify();
			cy.autoungrabify(true);
		}
		if (!editMode && connectDrag) endConnectDrag(false);
		refreshHotspots();
	});

	$effect(() => {
		if (!ready || editMode) return;
		void layout;
		runLayout();
	});
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<!-- Focusable shortcut host: bare-key bindings bubble from here, so the
     workspace needs a focus entry point for keyboard use. -->
<div
	bind:this={wrapper}
	role="application"
	aria-label={t('domain.canvas.workspace')}
	tabindex="0"
	style:--canvas-zoom-compensation={String(zoomCompensation)}
	class={cn('relative overflow-hidden rounded-lg border border-border bg-muted/30 select-none outline-none', className)}
	oncontextmenu={(event) => event.preventDefault()}
	onpointermove={reportCursorMove}
	onpointerdown={(event) => {
		// Clicking the canvas pulls focus here so shortcuts fire; never
		// steal focus from interactive children (port buttons, minimap).
		if ((event.target as HTMLElement).closest('button, input, select, textarea')) return;
		wrapper?.focus();
	}}
>
	<div
		bind:this={container}
		class={`w-full ${heightClass}`}
		role="img"
		aria-label={t('domain.canvas.canvas')}
	></div>
	{#if editMode && !connectDrag}
		{#each hotspots as spot (`${spot.id}:${spot.port}`)}
			<!-- Branch ports stay square so they read apart from round input/output ports. -->
			<button
				type="button"
				aria-label={spot.port === 'input'
					? t('domain.canvas.connectFrom', { id: spot.id })
					: spot.port === 'branch'
						? t('domain.canvas.connectFrom', { id: spot.id })
						: t('domain.canvas.connectFrom', { id: spot.id })}
				title={t('domain.canvas.dragToConnect', { id: spot.id })}
				disabled={!spot.enabled}
				class={cn(
					'absolute z-canvas h-3 w-3 -translate-x-1/2 -translate-y-1/2 cursor-crosshair rounded-full border bg-card',
					spot.port === 'input' && 'border-info hover:bg-info',
					spot.port === 'output' && 'border-success hover:bg-success',
					spot.port === 'branch' && 'rounded-full border-warning hover:bg-warning',
					!spot.enabled && 'cursor-not-allowed opacity-40',
				)}
				style:left={`${spot.x}px`}
				style:top={`${spot.y}px`}
				data-port={spot.port}
				onpointerdown={(event) => startConnect(event, spot)}
			></button>
		{/each}
	{/if}
	{#if connectDrag}
		<svg class="pointer-events-none absolute inset-0 z-canvas h-full w-full" role="presentation">
			<line
				x1={connectDrag.sx}
				y1={connectDrag.sy}
				x2={connectDrag.px}
				y2={connectDrag.py}
				class={connectDrag.target &&
				connectValid(connectDrag.source, connectDrag.target, connectDrag.sourcePort)
					? 'stroke-success'
					: 'stroke-destructive'}
				stroke-width="2"
				stroke-dasharray="5 4"
			/>
		</svg>
	{/if}
	{#if !ready}
		<div
			class="pointer-events-none absolute inset-0 flex items-center justify-center text-caption text-muted-foreground"
		>
			{t('domain.canvas.loadingRenderer')}
		</div>
	{:else if empty}
		<div
			class="pointer-events-none absolute inset-0 flex items-center justify-center text-caption text-muted-foreground"
		>
			{t('domain.canvas.noNodes')}
		</div>
	{/if}
	{#if hoverTip}
		<div
			class="surface-float pointer-events-none absolute z-canvas-float max-w-56 px-2 py-1 text-micro text-foreground"
			style:left={`${hoverTip.x}px`}
			style:top={`${hoverTip.y}px`}
			aria-hidden="true"
		>
			{hoverTip.text}
		</div>
	{/if}
	{#if presence.length > 0}
		{#each presence as peer (peer.clientId)}
			<div
				class="pointer-events-none absolute z-canvas-float"
				style:left={`${peer.x}px`}
				style:top={`${peer.y}px`}
				aria-hidden="true"
			>
				<svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
					<path d="M2 1 L12 7 L7.5 7.8 L6.2 12 Z" fill={peer.color} />
				</svg>
				<!-- Presence label sits on a runtime peer color, so white keeps contrast. -->
				<span
					class="ml-3 rounded-full px-1.5 py-px text-micro whitespace-nowrap text-white"
					style:background-color={peer.color}
				>
					{peer.name}
				</span>
			</div>
		{/each}
	{/if}
	<div
		class="pointer-events-none absolute right-2 bottom-2 rounded-md border border-border bg-card/90 px-2 py-1 text-micro text-muted-foreground"
	>
		{t('domain.canvas.summary', {
			nodes: nodes.length,
			edges: edges.length,
		})}{presence.length > 0 ? ` · ${presence.length} viewing` : ''}
	</div>
	{#if showMinimap && overview}
		{@const topLeft = miniXY(overview.view.x1, overview.view.y1)}
		{@const bottomRight = miniXY(overview.view.x2, overview.view.y2)}
		<div class="absolute bottom-2 left-2 rounded-md border border-border bg-card/90 p-1">
			<svg
				width={MINI_W}
				height={MINI_H}
				role="img"
				aria-label={t('domain.canvas.minimap')}
				class="block cursor-crosshair touch-none"
				onpointerdown={onMiniDown}
				onpointermove={onMiniMove}
				onpointerup={onMiniUp}
				onpointercancel={onMiniUp}
			>
				{#each overview.boxes as box (box.id)}
					{@const boxTopLeft = miniXY(box.x1, box.y1)}
					{@const boxBottomRight = miniXY(box.x2, box.y2)}
					<rect
						x={Math.min(boxTopLeft.x, boxBottomRight.x)}
						y={Math.min(boxTopLeft.y, boxBottomRight.y)}
						width={Math.max(2, Math.abs(boxBottomRight.x - boxTopLeft.x))}
						height={Math.max(2, Math.abs(boxBottomRight.y - boxTopLeft.y))}
						class="fill-transparent stroke-muted-foreground"
						stroke-width="1"
						stroke-dasharray="3 2"
					/>
				{/each}
				{#each overview.items as item (item.id)}
					{@const point = miniXY(item.x, item.y)}
					<rect
						x={point.x - 1.5}
						y={point.y - 1.5}
						width="3"
						height="3"
						rx="0.75"
						class="fill-muted-foreground"
					/>
				{/each}
				{#each miniLabels as box (`${box.x}:${box.y}`)}
					<text
						x={box.x + box.w / 2}
						y={box.y + box.h - 1}
						text-anchor="middle"
						font-size="5"
						class="fill-muted-foreground"
					>
						{box.text}
					</text>
				{/each}
				<rect
					x={Math.min(topLeft.x, bottomRight.x)}
					y={Math.min(topLeft.y, bottomRight.y)}
					width={Math.abs(bottomRight.x - topLeft.x)}
					height={Math.abs(bottomRight.y - topLeft.y)}
					class="fill-transparent stroke-info"
					stroke-width="1.5"
				/>
			</svg>
		</div>
	{/if}
</div>
