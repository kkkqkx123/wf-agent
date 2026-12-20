import { describe, expect, it } from 'vitest';
import { comboboxOptionId, moveComboboxActive } from './combobox';

describe('moveComboboxActive', () => {
	it('wraps at both ends when wrap is on', () => {
		expect(moveComboboxActive(2, 3, 'ArrowDown', { wrap: true })).toBe(0);
		expect(moveComboboxActive(0, 3, 'ArrowUp', { wrap: true })).toBe(2);
	});

	it('clamps at the edges when wrap is off', () => {
		expect(moveComboboxActive(2, 3, 'ArrowDown')).toBe(2);
		expect(moveComboboxActive(0, 3, 'ArrowUp')).toBe(0);
	});

	it('jumps by page size with PageUp and PageDown and clamps', () => {
		expect(moveComboboxActive(1, 20, 'PageDown', { pageSize: 8 })).toBe(9);
		expect(moveComboboxActive(15, 20, 'PageDown', { pageSize: 8 })).toBe(19);
		expect(moveComboboxActive(10, 20, 'PageUp', { pageSize: 8 })).toBe(2);
		expect(moveComboboxActive(3, 20, 'PageUp', { pageSize: 8 })).toBe(0);
	});

	it('supports Home and End', () => {
		expect(moveComboboxActive(4, 8, 'Home')).toBe(0);
		expect(moveComboboxActive(2, 8, 'End')).toBe(7);
	});

	it('starts from the ends when nothing is active yet', () => {
		expect(moveComboboxActive(-1, 5, 'ArrowDown', { wrap: true })).toBe(0);
		expect(moveComboboxActive(-1, 5, 'ArrowUp', { wrap: true })).toBe(4);
		expect(moveComboboxActive(-1, 5, 'Home')).toBeNull();
	});

	it('returns null for unknown keys and empty lists', () => {
		expect(moveComboboxActive(0, 0, 'ArrowDown', { wrap: true })).toBeNull();
		expect(moveComboboxActive(0, 5, 'Escape')).toBeNull();
		expect(moveComboboxActive(0, 5, 'Enter')).toBeNull();
	});

	it('keeps the highlight in range when the list shrinks', () => {
		expect(moveComboboxActive(7, 3, 'ArrowDown', { wrap: true })).toBe(0);
		expect(moveComboboxActive(7, 3, 'ArrowUp', { wrap: true })).toBe(1);
	});
});

describe('comboboxOptionId', () => {
	it('prefixes the list id so ids stay unique per combobox', () => {
		expect(comboboxOptionId('cmd-list', 0)).toBe('cmd-list-option-0');
		expect(comboboxOptionId('cmd-list', 'workflow-42')).toBe('cmd-list-option-workflow-42');
	});

	it('folds whitespace out of the id', () => {
		const id = comboboxOptionId('l', 'file\nsrc/a b.ts');
		expect(id).toBe('l-option-file_src/a_b.ts');
		expect(id).not.toMatch(/\s/);
	});
});
