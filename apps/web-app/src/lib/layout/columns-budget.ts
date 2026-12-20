/**
 * Column budget for the three-pane shell: sidebar, main content and the
 * docked inspector. Pure functions so viewport-driven layout decisions can
 * be unit tested without a browser.
 *
 * Responsibilities are split with the breakpoint system: the 1280px `wide`
 * breakpoint (`ui.inspectorDocked`) decides whether an unpinned inspector
 * may dock at all, while the budget decides actual widths and, when space
 * runs out, the degradation order. A pinned inspector is an explicit user
 * request to keep the dock, so it may hold below the breakpoint until even
 * the minimum widths no longer fit.
 *
 * The budget plans a single inspector column; dual-compare panes share the
 * same column and are out of scope here.
 */

/** Rendered width of the collapsed sidebar rail: Sidebar uses 3.5rem = 56px. */
export const SIDEBAR_RAIL_WIDTH = 56;

/**
 * Hard floor for the main content column. Mirrors the `--layout-content-min`
 * design token (tokens.css), which documents the same value for CSS.
 */
export const MAIN_CONTENT_MIN_WIDTH = 480;

/** Viewport width at which an unpinned inspector may dock; mirrors
 * `ui.inspectorDocked`. */
export const WIDE_VIEWPORT_MIN_WIDTH = 1280;

/**
 * Inspector and sidebar clamp bounds. These mirror the persisted preference
 * bounds in `preferences.svelte.ts`; the budget applies them to rendered
 * values so a drifted stored value can never break the layout.
 */
export const INSPECTOR_WIDTH_MIN = 240;
export const INSPECTOR_WIDTH_MAX = 720;
export const SIDEBAR_WIDTH_MIN = 120;
export const SIDEBAR_WIDTH_MAX = 360;

/** Viewport width that must stay usable beside an overlay sheet. */
export const SHEET_VIEWPORT_MARGIN = 24;

export interface ColumnsBudgetInput {
	/** Live viewport width in CSS pixels. */
	containerWidth: number;
	/** Persisted sidebar width preference; dragging writes this, not the DOM. */
	sidebarWidth: number;
	/** Persisted sidebar collapse preference. */
	sidebarCollapsed: boolean;
	/** Persisted inspector width preference. */
	inspectorWidth: number;
	/** Whether the current page has inspector content open. */
	inspectorOpen: boolean;
	/** Whether the user pinned the inspector to its dock. */
	inspectorPinned: boolean;
}

export interface ColumnsBudget {
	/** Sidebar width to render (rail width when effectively collapsed). */
	sidebarWidth: number;
	/** Effective collapse state. A suggestion only: never persisted, it
	 * yields as soon as space recovers. */
	sidebarCollapsed: boolean;
	/** Inspector width to render while docked. */
	inspectorWidth: number;
	/** Where the inspector lives: docked pane or overlay sheet. */
	inspectorMode: 'docked' | 'sheet';
}

function clampSidebarWidth(width: number): number {
	return Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, Math.round(width)));
}

function clampInspectorWidth(width: number): number {
	return Math.min(INSPECTOR_WIDTH_MAX, Math.max(INSPECTOR_WIDTH_MIN, Math.round(width)));
}

/**
 * Widest inspector width that keeps the main column at its floor, or null
 * when even the minimum width would squeeze the content too far.
 */
function dockableInspectorWidth(
	containerWidth: number,
	sidebarWidth: number,
	preferred: number,
): number | null {
	const maxInspector = containerWidth - sidebarWidth - MAIN_CONTENT_MIN_WIDTH;
	if (maxInspector < INSPECTOR_WIDTH_MIN) return null;
	return Math.min(preferred, INSPECTOR_WIDTH_MAX, maxInspector);
}

/**
 * Resolve the rendered column layout from persisted preferences and the
 * live viewport. Degradation order when space runs out: shrink the
 * inspector to its minimum, then (pinned only) collapse the sidebar to the
 * rail before degrading the inspector to a sheet; unpinned degrades to a
 * sheet first and only collapses the rail when the main column would still
 * miss its floor without the inspector overlay.
 */
export function computeColumnsBudget(input: ColumnsBudgetInput): ColumnsBudget {
	const containerWidth = Number.isFinite(input.containerWidth)
		? Math.max(0, Math.round(input.containerWidth))
		: 0;
	const inspectorPreferred = clampInspectorWidth(input.inspectorWidth);
	const sidebarRail = input.sidebarCollapsed
		? SIDEBAR_RAIL_WIDTH
		: clampSidebarWidth(input.sidebarWidth);

	// A closed inspector occupies no column and cannot dock.
	if (!input.inspectorOpen) {
		return {
			sidebarWidth: sidebarRail,
			sidebarCollapsed: input.sidebarCollapsed,
			inspectorWidth: inspectorPreferred,
			inspectorMode: 'sheet',
		};
	}

	// Unpinned inspectors follow the wide breakpoint; a pinned one may keep
	// the dock below it, down to the minimum-width floor.
	const mayDock = containerWidth >= WIDE_VIEWPORT_MIN_WIDTH || input.inspectorPinned;
	if (mayDock) {
		const dockedWidth = dockableInspectorWidth(containerWidth, sidebarRail, inspectorPreferred);
		if (dockedWidth !== null) {
			return {
				sidebarWidth: sidebarRail,
				sidebarCollapsed: input.sidebarCollapsed,
				inspectorWidth: dockedWidth,
				inspectorMode: 'docked',
			};
		}
		// Pinned holds the dock as long as possible: collapse the sidebar to
		// the rail before degrading to a sheet. A rail the user collapsed
		// themselves is never re-expanded here.
		if (input.inspectorPinned && !input.sidebarCollapsed) {
			const railWidth = dockableInspectorWidth(
				containerWidth,
				SIDEBAR_RAIL_WIDTH,
				inspectorPreferred,
			);
			if (railWidth !== null) {
				return {
					sidebarWidth: SIDEBAR_RAIL_WIDTH,
					sidebarCollapsed: true,
					inspectorWidth: railWidth,
					inspectorMode: 'docked',
				};
			}
		}
	}

	// Overlay mode. The sheet width is clamped to the viewport at the call
	// site; here only the main column floor decides whether the rail yields.
	if (containerWidth - sidebarRail < MAIN_CONTENT_MIN_WIDTH) {
		return {
			sidebarWidth: SIDEBAR_RAIL_WIDTH,
			sidebarCollapsed: true,
			inspectorWidth: inspectorPreferred,
			inspectorMode: 'sheet',
		};
	}
	return {
		sidebarWidth: sidebarRail,
		sidebarCollapsed: input.sidebarCollapsed,
		inspectorWidth: inspectorPreferred,
		inspectorMode: 'sheet',
	};
}

/**
 * Overlay sheet width for the inspector: the persisted preference is a
 * wish, the viewport is the law. Keeps the sheet inside the viewport on
 * small screens where a desktop-width pane would overflow.
 */
export function clampSheetWidth(preferredWidth: number, viewportWidth: number): number {
	const preferred = Number.isFinite(preferredWidth) ? Math.max(0, Math.round(preferredWidth)) : 0;
	const viewport = Number.isFinite(viewportWidth) ? Math.max(0, Math.round(viewportWidth)) : 0;
	return Math.min(preferred, Math.max(0, viewport - SHEET_VIEWPORT_MARGIN));
}
