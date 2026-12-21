import type { PanelId } from './workbench.svelte';

/** Widest viewport that stacks the git workbench into a single pane. */
export const NARROW_MAX_WIDTH = 1024;

/** Narrow layouts show one pane at a time instead of stacking board and main. */
export function isNarrowWidth(width: number): boolean {
	return width < NARROW_MAX_WIDTH;
}

const DETAIL_PANELS: ReadonlySet<PanelId> = new Set<PanelId>([
	'files',
	'conflicts',
	'commits',
	'remoteBranches',
	'tags',
	'reflog',
]);

/** Only panels whose selection feeds the main view can open the narrow detail pane. */
export function hasDetailView(panel: PanelId): boolean {
	return DETAIL_PANELS.has(panel);
}
