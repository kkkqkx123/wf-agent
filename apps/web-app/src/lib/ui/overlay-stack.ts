/**
 * Shared layer stack for modal overlays.
 *
 * Only the topmost overlay reacts to Escape, and the document body keeps its
 * previous overflow while at least one overlay is open.
 */
const stack: string[] = [];
let previousOverflow: string | null = null;

function lockScroll(): void {
	if (typeof document === 'undefined') return;
	previousOverflow = document.body.style.overflow;
	document.body.style.overflow = 'hidden';
}

function unlockScroll(): void {
	if (typeof document === 'undefined') return;
	if (previousOverflow !== null) {
		document.body.style.overflow = previousOverflow;
		previousOverflow = null;
	}
}

/** Registers an open overlay. Repeated calls for the same id are ignored. */
export function acquireOverlay(id: string): void {
	if (stack.includes(id)) return;
	stack.push(id);
	if (stack.length === 1) lockScroll();
}

/** Removes an overlay and restores scroll once the stack is empty. */
export function releaseOverlay(id: string): void {
	const index = stack.lastIndexOf(id);
	if (index === -1) return;
	stack.splice(index, 1);
	if (stack.length === 0) unlockScroll();
}

/** Whether the given overlay is the most recently opened one. */
export function isTopOverlay(id: string): boolean {
	return stack.length > 0 && stack[stack.length - 1] === id;
}

/** Number of currently open overlays. */
export function overlayDepth(): number {
	return stack.length;
}

/** Test helper: clears the layer stack and any scroll lock it owns. */
export function resetOverlayStack(): void {
	stack.length = 0;
	unlockScroll();
}
