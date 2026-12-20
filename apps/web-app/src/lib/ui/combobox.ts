/**
 * Shared combobox selection model.
 *
 * The keyboard math and the option id derivation live here as pure
 * functions so every combobox host (command palette, instance pickers,
 * mention popup) moves its active row the same way. Components render the
 * ARIA wiring (`ComboboxList` / `ComboboxOption`); hosts own the input.
 */

export interface ComboboxMoveOptions {
	/** Cycle at both ends; when false movement clamps at the edges. */
	wrap?: boolean;
	/** Row jump applied by PageUp / PageDown. */
	pageSize?: number;
}

const DEFAULT_PAGE_SIZE = 10;

/**
 * Compute the next active index for a combobox key event.
 *
 * Returns `null` when the key does not move the highlight (unknown keys,
 * empty lists), so hosts can fall through to their own handling. Arrow
 * keys honor `wrap`, PageUp/PageDown and Home/End always clamp. With no
 * active row yet (`current < 0`) ArrowDown lands on the first row and
 * ArrowUp on the last one.
 */
export function moveComboboxActive(
	current: number,
	total: number,
	key: string,
	options: ComboboxMoveOptions = {},
): number | null {
	if (total <= 0) return null;
	const { wrap = false, pageSize = DEFAULT_PAGE_SIZE } = options;
	if (current < 0) {
		if (key === 'ArrowDown') return 0;
		if (key === 'ArrowUp') return total - 1;
		return null;
	}
	const clamped = Math.min(current, total - 1);
	switch (key) {
		case 'ArrowDown':
			return wrap ? (clamped + 1) % total : Math.min(clamped + 1, total - 1);
		case 'ArrowUp':
			return wrap ? (clamped - 1 + total) % total : Math.max(clamped - 1, 0);
		case 'Home':
			return 0;
		case 'End':
			return total - 1;
		case 'PageDown':
			return Math.min(clamped + pageSize, total - 1);
		case 'PageUp':
			return Math.max(clamped - pageSize, 0);
		default:
			return null;
	}
}

/**
 * DOM id of an option row, prefixed by the listbox id so option ids stay
 * unique per combobox. Whitespace is folded away because DOM ids and
 * `aria-activedescendant` references cannot contain spaces.
 */
export function comboboxOptionId(listId: string, key: string | number): string {
	const safe = String(key).replace(/\s+/g, '_');
	return `${listId}-option-${safe}`;
}
