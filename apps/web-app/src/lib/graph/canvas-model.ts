/** Shared geometry types for the graph canvas and its logic modules. */

/**
 * The draft document the canvas editor writes a workflow's edits under.
 *
 * A draft is a document of its own, so it carries its own id; the suffix
 * ties it back to the workflow whose canvas produced it.
 */
export function canvasDraftId(workflowId: string): string {
	return `${workflowId}-canvas`;
}

export interface CanvasPosition {
	x: number;
	y: number;
}

export interface CanvasMove {
	id: string;
	position: CanvasPosition;
}

export interface CanvasContext {
	kind: 'node' | 'edge' | 'blank';
	id: string | null;
	x: number;
	y: number;
}

export interface MiniBounds {
	minX: number;
	minY: number;
	w: number;
	h: number;
}

export interface MiniOverview {
	items: Array<{ id: string; x: number; y: number; label?: string }>;
	boxes: Array<{
		id: string;
		x1: number;
		y1: number;
		x2: number;
		y2: number;
	}>;
	bounds: MiniBounds;
	view: { x1: number; y1: number; x2: number; y2: number };
}

export type ConnectPort = 'input' | 'output' | 'branch';

export interface ConnectSpot {
	id: string;
	x: number;
	y: number;
	port: ConnectPort;
	enabled: boolean;
}

export interface ConnectDrag {
	source: string;
	sourcePort: ConnectPort;
	sx: number;
	sy: number;
	px: number;
	py: number;
	target: string | null;
}

/** A remote cursor rendered over the canvas. Coordinates are CSS pixels
 * relative to the canvas wrapper, matching the hotspot overlay. */
export interface PresenceCursor {
	clientId: string;
	name: string;
	color: string;
	x: number;
	y: number;
}
