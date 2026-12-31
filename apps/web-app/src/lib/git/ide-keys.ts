export type IdeKeyAction =
	| { kind: 'move'; delta: 1 | -1 }
	| { kind: 'toggle' }
	| { kind: 'open' }
	| { kind: 'discard' }
	| { kind: 'refresh' }
	| { kind: 'clear' };

export interface IdeKeyInput {
	key: string;
	metaKey?: boolean;
	ctrlKey?: boolean;
	altKey?: boolean;
	shiftKey?: boolean;
	editableTarget?: boolean;
	dialogOpen?: boolean;
}

/** Whether the keyboard event originates from a field that owns its keys. */
export function isEditableKeyTarget(target: EventTarget | null): boolean {
	const element = target as HTMLElement | null;
	if (!element || typeof element.closest !== 'function') return false;
	return element.closest('input, textarea, select, [contenteditable="true"]') !== null;
}

/**
 * Map one key press inside the IDE git panel to a panel action. The panel is
 * focus-scoped, so this only decides the semantic action; callers keep focus
 * handling and scrolling.
 */
export function idePanelKeyAction(input: IdeKeyInput): IdeKeyAction | null {
	if (input.dialogOpen || input.editableTarget) return null;
	if (input.metaKey || input.ctrlKey || input.altKey) return null;
	const key = input.key;
	if (key === 'j' || key === 'ArrowDown') return { kind: 'move', delta: 1 };
	if (key === 'k' || key === 'ArrowUp') return { kind: 'move', delta: -1 };
	if (key === ' ') return { kind: 'toggle' };
	if (key === 'Enter') return { kind: 'open' };
	if (key === 'd' || key === 'D') return { kind: 'discard' };
	if (key === 'r' || key === 'R') return { kind: 'refresh' };
	if (key === 'Escape') return { kind: 'clear' };
	return null;
}

/** Next row index for a move action, clamped to the visible row range. */
export function nextRowIndex(current: number, length: number, delta: 1 | -1): number {
	if (length <= 0) return -1;
	if (current < 0) return delta > 0 ? 0 : length - 1;
	const next = current + delta;
	if (next < 0) return 0;
	if (next >= length) return length - 1;
	return next;
}
