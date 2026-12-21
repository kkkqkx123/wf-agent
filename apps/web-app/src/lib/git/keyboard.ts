import { tick } from 'svelte';
import type { GitWorkbench, PanelId } from './workbench.svelte';
import { parseToken } from './parse';

function editableTarget(target: EventTarget | null): boolean {
	const element = target as HTMLElement | null;
	if (!element || typeof element.closest !== 'function') return false;
	return element.closest('input, textarea, select, [contenteditable="true"], .xterm') !== null;
}

export interface PageKeyActions {
	/** Focus the rendered board row for a panel selection. */
	focusBoardRow(panel: PanelId, id: string): void;
	/** Focus the first board row of a panel, falling back to its filter input. */
	focusFirstBoardRow(panel: PanelId): void;
}

/**
 * Window-level keyboard handler for the git page. Selection and panel state
 * live in the workbench; this module only dispatches keys and manages focus.
 *
 * Tab stays native so keyboard users can always leave the board toward the
 * main view, the key input and the status bar. Panel cycling uses [ and ],
 * direct jumps use the g prefix. Enter selects, and a second Enter on the
 * already selected row opens the detail view.
 */
export function createPageKeyHandler(
	workbench: GitWorkbench,
	actions: PageKeyActions,
): (event: KeyboardEvent) => Promise<void> {
	let pendingPanelJump = false;
	let pendingTimer: ReturnType<typeof setTimeout> | null = null;
	const clearPendingJump = (): void => {
		pendingPanelJump = false;
		workbench.pendingJump = false;
		if (pendingTimer) {
			clearTimeout(pendingTimer);
			pendingTimer = null;
		}
	};
	return async (event: KeyboardEvent): Promise<void> => {
		if (workbench.dialogOpen || workbench.helpOpen) {
			clearPendingJump();
			return;
		}
		if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key === '/') {
			event.preventDefault();
			workbench.focusKeyInput();
			return;
		}
		const rawTarget = event.target as HTMLElement | null;
		const filterInput = rawTarget?.closest?.('[id^="git-filter"]') as HTMLInputElement | null;
		if (filterInput) {
			if (event.key === 'ArrowDown' || event.key === 'Enter') {
				event.preventDefault();
				actions.focusFirstBoardRow(workbench.panel);
				return;
			}
			if (event.key === 'Escape') {
				event.preventDefault();
				if (filterInput.value !== '') {
					filterInput.value = '';
					filterInput.dispatchEvent(new Event('input', { bubbles: true }));
					return;
				}
				filterInput.blur();
				actions.focusFirstBoardRow(workbench.panel);
				return;
			}
			if (event.key === 'ArrowUp') {
				event.preventDefault();
				return;
			}
		}
		if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) {
			clearPendingJump();
			return;
		}
		if (editableTarget(event.target)) return;
		if (pendingPanelJump) {
			const second = event.key;
			clearPendingJump();
			if (second === 'Escape') {
				event.preventDefault();
				return;
			}
			const jumpTargets: Record<string, PanelId> = {
				f: 'files',
				k: 'conflicts',
				w: 'worktrees',
				u: 'submodules',
				b: 'branches',
				m: 'remoteBranches',
				r: 'remotes',
				t: 'tags',
				c: 'commits',
				l: 'reflog',
				s: 'stash',
			};
			const jumped = jumpTargets[second.toLowerCase()];
			if (jumped) {
				event.preventDefault();
				workbench.panel = jumped;
				if (workbench.narrowLayout && workbench.detailPane) workbench.hideDetail(true);
				else actions.focusFirstBoardRow(jumped);
				return;
			}
		}
		const target = event.target as HTMLElement | null;
		const inBoard = target?.closest?.('#git-board') != null;
		const inMain = target?.closest?.('#git-main') != null;
		const boardRow = target?.closest?.('[data-board-row]') as HTMLElement | null;
		const panel = workbench.panel;

		// [ and ] cycle panels; Tab is left native for focus escape.
		if (event.key === '[' || event.key === ']') {
			event.preventDefault();
			const next = workbench.cyclePanel(event.key === ']' ? 1 : -1);
			if (workbench.narrowLayout && workbench.detailPane) workbench.hideDetail(true);
			else actions.focusFirstBoardRow(next);
			return;
		}
		const navKey = event.key.toLowerCase();
		if (
			(navKey === 'j' ||
				navKey === 'k' ||
				event.key === 'ArrowDown' ||
				event.key === 'ArrowUp') &&
			inBoard
		) {
			event.preventDefault();
			const delta = navKey === 'j' || event.key === 'ArrowDown' ? 1 : -1;
			if (event.shiftKey) workbench.beginRangeExtension(panel);
			const id = await workbench.stepSelection(delta);
			if (id) actions.focusBoardRow(panel, id);
			return;
		}
		if (
			(navKey === 'j' ||
				navKey === 'k' ||
				event.key === 'ArrowDown' ||
				event.key === 'ArrowUp') &&
			inMain
		) {
			const focusables = Array.from(
				document.querySelectorAll<HTMLElement>(
					'#git-main button:not([disabled]), #git-main input:not([disabled]), #git-main [data-stage-row][tabindex]',
				),
			).filter((el) => el.offsetParent !== null);
			if (focusables.length === 0) return;
			event.preventDefault();
			const active = document.activeElement as HTMLElement | null;
			const index = active ? focusables.indexOf(active) : -1;
			const delta = event.key === 'j' || event.key === 'ArrowDown' ? 1 : -1;
			const next =
				index < 0
					? delta > 0
						? focusables[0]
						: focusables[focusables.length - 1]
					: focusables[Math.min(focusables.length - 1, Math.max(0, index + delta))];
			next?.focus();
			return;
		}
		if (event.key === '?') {
			workbench.helpOpen = true;
			return;
		}
		if (event.key === '/') {
			event.preventDefault();
			workbench.focusFilter();
			return;
		}
		if (event.key === 'Enter') {
			// First Enter selects the focused row; a second Enter on the
			// already selected row opens the detail view, so preview and
			// staging keep distinct gestures.
			if (boardRow) {
				event.preventDefault();
				const rowPanel = (boardRow.dataset.boardPanel as PanelId) ?? panel;
				const rowId = boardRow.dataset.boardId;
				if (!rowId) return;
				const alreadySelected = workbench.selectedIdFor(rowPanel) === rowId;
				await workbench.activateRow(rowPanel, rowId);
				// Narrow layouts swap the board for the detail pane; the
				// workbench moves focus with it, so stop before the
				// second-Enter detail gesture.
				if (workbench.narrowLayout && workbench.detailPane) {
					return;
				}
				if (alreadySelected && rowPanel === workbench.panel) {
					if ((rowPanel === 'files' || rowPanel === 'conflicts') && workbench.viewMode === 'diff') {
						workbench.setViewMode('staging');
					} else if (rowPanel === 'commits' && workbench.viewMode === 'diff') {
						workbench.setViewMode('commitFiles');
					} else if (rowPanel === 'submodules') {
						await workbench.runActionId('submodule.enter');
					} else if (rowPanel === 'worktrees') {
						await workbench.runActionId('worktree.switch');
					}
				}
				return;
			}
			return;
		}
		if (event.key === 'Escape') {
			if (workbench.isRangeActive()) {
				event.preventDefault();
				workbench.clearRangeSelection();
				return;
			}
			if (workbench.selectionSize > 0) {
				event.preventDefault();
				workbench.clearSelection();
				return;
			}
			if (workbench.narrowLayout && workbench.detailPane) {
				event.preventDefault();
				workbench.layoutFocus = 'board';
				workbench.hideDetail(true);
				return;
			}
			if (
				(panel === 'files' || panel === 'conflicts') &&
				(workbench.viewMode === 'staging' || workbench.viewMode === 'blame')
			) {
				workbench.setViewMode('diff');
				workbench.layoutFocus = 'board';
			} else if (panel === 'commits' && workbench.viewMode === 'commitFiles') {
				workbench.setViewMode('diff');
				workbench.layoutFocus = 'board';
			} else if (workbench.layoutFocus === 'main' || workbench.layoutFocus === 'board') {
				workbench.layoutFocus = 'none';
			}
			// Stay in `none` while already there: Esc only steps back, it never
			// toggles the board zoom and never leaves the current panel.
			(event.target as HTMLElement | null)?.blur?.();
			const fallback =
				document.querySelector<HTMLButtonElement>(
					`#git-board [data-board-panel="${CSS.escape(panel)}"]`,
				) ??
				document.getElementById(`git-filter-${CSS.escape(panel)}`) ??
				document.querySelector<HTMLElement>('#git-board');
			fallback?.focus();
			return;
		}
		if (event.key === '1') {
			event.preventDefault();
			workbench.layoutFocus = 'board';
			workbench.hideDetail(true);
			return;
		}
		if (event.key === '2') {
			event.preventDefault();
			workbench.layoutFocus = 'main';
			workbench.showDetail();
			await tick();
			workbench.focusMainControl();
			return;
		}
		// Printable keys run the bound panel action. Staging rows own their own
		// Space/Enter handling and stop propagation, so only unhandled keys
		// reach the token parser here.
		if (event.key.length === 1) {
			if (event.key === 'g') {
				event.preventDefault();
				pendingPanelJump = true;
				workbench.pendingJump = true;
				if (pendingTimer) clearTimeout(pendingTimer);
				pendingTimer = setTimeout(clearPendingJump, 800);
				return;
			}
			// Panel Space bindings only apply inside the board: outside it Space
			// keeps its native meaning (scroll / control activation) instead of
			// acting on the current selection. This mirrors the j/k board scope.
			if (event.key === ' ' && !inBoard) return;
			if (event.key === ' ') {
				// Conflicts have no destructive single-key default: Space moves
				// focus to the resolution buttons in the main view instead of
				// re-selecting the row.
				if (panel === 'conflicts' && target?.closest?.('[data-board-row]')) {
					event.preventDefault();
					const resolution = Array.from(
						document.querySelectorAll<HTMLButtonElement>('#git-main button:not([disabled])'),
					).find((el) => el.offsetParent !== null);
					resolution?.focus();
					if (resolution) workbench.layoutFocus = 'main';
					return;
				}
				// A focused board row is a plain selection button: native Space
				// would only re-select it, so run the panel Space binding
				// (stage.toggle / branch.checkout / worktree.switch) instead. Other buttons keep
				// native activation. Panels without a Space binding leave Space alone.
				// In tree mode a focused directory row stages everything under
				// it instead of running the panel Space binding.
				const boardRow = target?.closest?.('[data-board-row]') as HTMLElement | null;
				if (panel === 'files' && boardRow?.dataset.boardId?.startsWith('dir:')) {
					event.preventDefault();
					await workbench.stageDirectory(boardRow.dataset.boardId.slice(4));
					return;
				}
				if (target?.closest?.('[data-board-row]')) {
					const result = parseToken(' ', panel);
					if (result.kind === 'action' && result.action) {
						event.preventDefault();
						await workbench.runActionId(result.action);
					}
					return;
				}
				if (target?.closest?.('button')) return;
			}
			const result = parseToken(event.key, panel);
			if (result.kind === 'action' && result.action) {
				event.preventDefault();
				await workbench.runActionId(result.action);
			}
		}
	};
}
