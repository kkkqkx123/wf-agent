import { describe, expect, it } from 'vitest';
import { idePanelKeyAction, nextRowIndex } from './ide-keys';

describe('idePanelKeyAction', () => {
	it('maps navigation keys to move actions', () => {
		expect(idePanelKeyAction({ key: 'j' })).toEqual({ kind: 'move', delta: 1 });
		expect(idePanelKeyAction({ key: 'ArrowDown' })).toEqual({ kind: 'move', delta: 1 });
		expect(idePanelKeyAction({ key: 'k' })).toEqual({ kind: 'move', delta: -1 });
		expect(idePanelKeyAction({ key: 'ArrowUp' })).toEqual({ kind: 'move', delta: -1 });
	});

	it('maps the panel action keys', () => {
		expect(idePanelKeyAction({ key: ' ' })).toEqual({ kind: 'toggle' });
		expect(idePanelKeyAction({ key: 'Enter' })).toEqual({ kind: 'open' });
		expect(idePanelKeyAction({ key: 'd' })).toEqual({ kind: 'discard' });
		expect(idePanelKeyAction({ key: 'D' })).toEqual({ kind: 'discard' });
		expect(idePanelKeyAction({ key: 'r' })).toEqual({ kind: 'refresh' });
		expect(idePanelKeyAction({ key: 'Escape' })).toEqual({ kind: 'clear' });
	});

	it('ignores editable targets, dialogs and modifier chords', () => {
		expect(idePanelKeyAction({ key: 'j', editableTarget: true })).toBeNull();
		expect(idePanelKeyAction({ key: 'j', dialogOpen: true })).toBeNull();
		expect(idePanelKeyAction({ key: 'j', metaKey: true })).toBeNull();
		expect(idePanelKeyAction({ key: 'r', ctrlKey: true })).toBeNull();
		expect(idePanelKeyAction({ key: 'd', altKey: true })).toBeNull();
	});

	it('returns null for unrelated keys', () => {
		expect(idePanelKeyAction({ key: 'x' })).toBeNull();
		expect(idePanelKeyAction({ key: 'Tab' })).toBeNull();
	});
});

describe('nextRowIndex', () => {
	it('clamps movement inside the visible range', () => {
		expect(nextRowIndex(-1, 3, 1)).toBe(0);
		expect(nextRowIndex(-1, 3, -1)).toBe(2);
		expect(nextRowIndex(0, 3, -1)).toBe(0);
		expect(nextRowIndex(2, 3, 1)).toBe(2);
		expect(nextRowIndex(1, 3, 1)).toBe(2);
		expect(nextRowIndex(1, 3, -1)).toBe(0);
	});

	it('returns -1 when there are no rows', () => {
		expect(nextRowIndex(0, 0, 1)).toBe(-1);
		expect(nextRowIndex(-1, 0, -1)).toBe(-1);
	});
});
