import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
	INSPECTOR_WIDTH_MIN,
	MAIN_CONTENT_MIN_WIDTH,
	SIDEBAR_RAIL_WIDTH,
	clampSheetWidth,
	computeColumnsBudget,
} from '#lib/layout/columns-budget';
import type { ColumnsBudgetInput } from '#lib/layout/columns-budget';

function budgetInput(overrides: Partial<ColumnsBudgetInput> = {}): ColumnsBudgetInput {
	return {
		containerWidth: 1440,
		sidebarWidth: 212,
		sidebarCollapsed: false,
		inspectorWidth: 360,
		inspectorOpen: true,
		inspectorPinned: false,
		...overrides,
	};
}

describe('computeColumnsBudget', () => {
	it('docks at the preferred width when space is ample', () => {
		const budget = computeColumnsBudget(budgetInput());
		expect(budget).toEqual({
			sidebarWidth: 212,
			sidebarCollapsed: false,
			inspectorWidth: 360,
			inspectorMode: 'docked',
		});
	});

	it('keeps a user-collapsed sidebar on the rail while docked', () => {
		const budget = computeColumnsBudget(budgetInput({ sidebarCollapsed: true }));
		expect(budget.inspectorMode).toBe('docked');
		expect(budget.sidebarWidth).toBe(SIDEBAR_RAIL_WIDTH);
		expect(budget.sidebarCollapsed).toBe(true);
		expect(budget.inspectorWidth).toBe(360);
	});

	it('shrinks the docked inspector before the main column misses its floor', () => {
		const budget = computeColumnsBudget(
			budgetInput({ containerWidth: 1280, sidebarWidth: 360, inspectorWidth: 720 }),
		);
		expect(budget.inspectorMode).toBe('docked');
		expect(budget.inspectorWidth).toBe(1280 - 360 - MAIN_CONTENT_MIN_WIDTH);
		expect(budget.sidebarCollapsed).toBe(false);
		expect(budget.sidebarWidth).toBe(360);
	});

	it('degrades an unpinned inspector to a sheet below the wide breakpoint', () => {
		const budget = computeColumnsBudget(budgetInput({ containerWidth: 1100 }));
		expect(budget.inspectorMode).toBe('sheet');
		expect(budget.sidebarCollapsed).toBe(false);
		expect(budget.inspectorWidth).toBe(360);
	});

	it('leaves the sidebar expanded when the sheet still leaves enough content', () => {
		const budget = computeColumnsBudget(budgetInput({ containerWidth: 1100, sidebarWidth: 360 }));
		expect(budget.inspectorMode).toBe('sheet');
		expect(budget.sidebarCollapsed).toBe(false);
		expect(budget.sidebarWidth).toBe(360);
	});

	it('collapses the rail for an unpinned sheet when the main column would miss its floor', () => {
		const budget = computeColumnsBudget(
			budgetInput({ containerWidth: 700, sidebarWidth: 360, inspectorPinned: false }),
		);
		expect(budget.inspectorMode).toBe('sheet');
		expect(budget.sidebarCollapsed).toBe(true);
		expect(budget.sidebarWidth).toBe(SIDEBAR_RAIL_WIDTH);
	});

	it('keeps a pinned inspector docked below the breakpoint by collapsing the sidebar', () => {
		const budget = computeColumnsBudget(
			budgetInput({
				containerWidth: 900,
				sidebarWidth: 360,
				inspectorWidth: 720,
				inspectorPinned: true,
			}),
		);
		expect(budget.inspectorMode).toBe('docked');
		expect(budget.sidebarCollapsed).toBe(true);
		expect(budget.sidebarWidth).toBe(SIDEBAR_RAIL_WIDTH);
		expect(budget.inspectorWidth).toBe(900 - SIDEBAR_RAIL_WIDTH - MAIN_CONTENT_MIN_WIDTH);
	});

	it('docks a pinned inspector exactly at the minimum width floor', () => {
		const containerWidth = SIDEBAR_RAIL_WIDTH + INSPECTOR_WIDTH_MIN + MAIN_CONTENT_MIN_WIDTH;
		const budget = computeColumnsBudget(
			budgetInput({ containerWidth, sidebarWidth: 360, inspectorPinned: true }),
		);
		expect(budget.inspectorMode).toBe('docked');
		expect(budget.inspectorWidth).toBe(INSPECTOR_WIDTH_MIN);
		expect(budget.sidebarCollapsed).toBe(true);
	});

	it('degrades a pinned inspector to a sheet only when even the rail cannot fit it', () => {
		const budget = computeColumnsBudget(
			budgetInput({ containerWidth: 700, sidebarWidth: 360, inspectorPinned: true }),
		);
		expect(budget.inspectorMode).toBe('sheet');
		expect(budget.sidebarCollapsed).toBe(true);
		expect(budget.sidebarWidth).toBe(SIDEBAR_RAIL_WIDTH);
		expect(budget.inspectorWidth).toBe(360);
	});

	it('returns a sheet passthrough when the inspector is closed', () => {
		const budget = computeColumnsBudget(budgetInput({ inspectorOpen: false, inspectorWidth: 720 }));
		expect(budget.inspectorMode).toBe('sheet');
		expect(budget.inspectorWidth).toBe(720);
		expect(budget.sidebarCollapsed).toBe(false);
		expect(budget.sidebarWidth).toBe(212);
	});

	it('treats non-finite or negative containers as no space', () => {
		expect(computeColumnsBudget(budgetInput({ containerWidth: Number.NaN })).inspectorMode).toBe(
			'sheet',
		);
		expect(computeColumnsBudget(budgetInput({ containerWidth: -10 })).inspectorMode).toBe('sheet');
	});

	it('clamps stored widths that drifted out of bounds', () => {
		const budget = computeColumnsBudget(
			budgetInput({ containerWidth: 1600, sidebarWidth: 900, inspectorWidth: 5000 }),
		);
		expect(budget.sidebarWidth).toBe(360);
		expect(budget.inspectorWidth).toBe(720);
	});
});

describe('clampSheetWidth', () => {
	it('keeps the preferred width when the viewport allows it', () => {
		expect(clampSheetWidth(720, 1440)).toBe(720);
	});

	it('clamps the sheet to the viewport minus the safety margin', () => {
		expect(clampSheetWidth(720, 600)).toBe(600 - 24);
	});

	it('never returns a negative width on tiny viewports', () => {
		expect(clampSheetWidth(720, 10)).toBe(0);
		expect(clampSheetWidth(240, 20)).toBe(0);
	});

	it('rounds fractional input', () => {
		expect(clampSheetWidth(360.6, 1440)).toBe(361);
	});
});

describe('token sync', () => {
	it('mirrors the --layout-content-min token value', () => {
		// Keep the TS floor and the CSS token from drifting apart.
		const css = readFileSync(new URL('../ui/styles/tokens.css', import.meta.url), 'utf8');
		expect(css).toContain(`--layout-content-min: ${MAIN_CONTENT_MIN_WIDTH}px;`);
	});
});
