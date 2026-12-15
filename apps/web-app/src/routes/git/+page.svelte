<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import GitBoard from '#lib/components/domain/git/GitBoard.svelte';
	import GitCommandLog from '#lib/components/domain/git/GitCommandLog.svelte';
	import GitMainView from '#lib/components/domain/git/GitMainView.svelte';
	import GitKeyInput from '#lib/components/domain/git/GitKeyInput.svelte';
	import GitStatusBar from '#lib/components/domain/git/GitStatusBar.svelte';

	import GitActionDialogs from '#lib/components/domain/git/GitActionDialogs.svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { gotoWithParams, parseListParams } from '#lib/utils/route';
	import { buildIdeUrl } from '#lib/utils/ide-url';
	import {
		GitWorkbench,
		defaultViewModeForPanel,
		isViewModeValidForPanel,
	} from '#lib/git/workbench.svelte';
	import type { MainViewMode, PanelId } from '#lib/git/workbench.svelte';
	import { BoardResize } from '#lib/git/board-resize.svelte';
	import { createPageKeyHandler } from '#lib/git/keyboard';
	import { t } from '#lib/i18n';

	const requested = parseListParams(page.url as unknown as URL).panel;
	const requestedTab = parseListParams(page.url as unknown as URL).tab;
	const workbench = new GitWorkbench();
	workbench.panel =
		requested === 'files' ||
		requested === 'conflicts' ||
		requested === 'worktrees' ||
		requested === 'remotes' ||
		requested === 'tags' ||
		requested === 'submodules' ||
		requested === 'branches' ||
		requested === 'commits' ||
		requested === 'reflog' ||
		requested === 'stash'
			? (requested as PanelId)
			: 'files';
	const requestedMode = requestedTab as MainViewMode;
	if (
		(requestedMode === 'diff' || requestedMode === 'staging' || requestedMode === 'commitFiles') &&
		isViewModeValidForPanel(requestedMode, workbench.panel)
	) {
		workbench.viewMode = requestedMode;
	} else {
		workbench.viewMode = defaultViewModeForPanel(workbench.panel);
	}
	let lastPanel = $state(workbench.panel);
	// Mount the terminal once and hide it afterwards: reopening reuses the
	// live sessions instead of rebuilding the panel from persistence.
	let terminalMounted = $state(false);

	// Terminal focus gives the viewport half the window height; the panel
	// keeps its own fixed height in every other mode.
	const terminalViewportStyle = $derived(
		workbench.layoutFocus === 'terminal' ? 'height: min(50vh, 480px)' : undefined,
	);

	$effect(() => {
		if (workbench.terminalOpen) terminalMounted = true;
	});

	const boardResize = new BoardResize({
		storageKey: 'git-board-width',
		default: 1 / 3,
		min: 0.2,
		max: 0.5,
	});
	let boardLayout: HTMLElement | null = $state(null);

	/** Pixel deltas from the shared handle become board-width proportions. */
	function onBoardResize(delta: number): void {
		const containerWidth = boardLayout?.getBoundingClientRect().width ?? 0;
		if (containerWidth > 0) boardResize.nudge(delta / containerWidth);
	}

	function focusBoardRow(panel: PanelId, id: string): void {
		document
			.querySelector<HTMLButtonElement>(
				`#git-board [data-board-panel="${panel}"][data-board-id="${CSS.escape(id)}"]`,
			)
			?.focus();
	}

	function focusFirstBoardRow(panel: PanelId): void {
		const first = document.querySelector<HTMLButtonElement>(
			`#git-board [data-board-panel="${panel}"]`,
		);
		if (first) {
			first.focus();
			return;
		}
		document.getElementById(`git-filter-${panel}`)?.focus();
	}

	const onPageKeydown = createPageKeyHandler(workbench, { focusBoardRow, focusFirstBoardRow });

	onMount(() => {
		workbench.start();
		// Board-first focus: single-key shortcuts work immediately, the key
		// input is only focused explicitly (Ctrl+/ or the status bar).
		document.querySelector<HTMLElement>('#git-board')?.focus();
		window.addEventListener('keydown', onPageKeydown);
	});
	onDestroy(() => {
		window.removeEventListener('keydown', onPageKeydown);
		workbench.stop();
	});

	function gotoOpenInIde(selection: string | null): void {
		if (!selection) {
			void goto(resolve('/ide'));
			return;
		}
		void goto(buildIdeUrl(selection));
	}

	$effect(() => {
		const currentPanel = workbench.panel;
		if (currentPanel !== lastPanel) {
			lastPanel = currentPanel;
			if (
				currentPanel === 'branches' ||
				currentPanel === 'remotes' ||
				currentPanel === 'worktrees' ||
				currentPanel === 'submodules' ||
				currentPanel === 'stash' ||
				currentPanel === 'status'
			) {
				// Panels without a dedicated main view must not keep
				// showing the previous file or commit diff as their own.
				workbench.diff = [];
				workbench.stagedDiff = [];
				workbench.commitFiles = [];
				workbench.commitFileDiffPath = null;
				workbench.blameLines = [];
			}
			workbench.setViewMode(defaultViewModeForPanel(currentPanel));
		}
	});

	$effect(() => {
		void gotoWithParams(page.url as unknown as URL, {
			panel: workbench.panel === 'status' ? '' : workbench.panel,
			tab: workbench.viewMode,
		});
	});
</script>

<PageShell
	title={t('page.git.title')}
	contentClass="xl:overflow-hidden"
	onrefresh={() => void workbench.reload()}
>
	{#snippet actions()}
		{#if workbench.meta}
			<Badge variant="neutral">{workbench.meta.branch || t('page.git.noBranch')}</Badge>
			{#if workbench.meta.upstream}
				<Badge variant="neutral"
					>{workbench.meta.upstream} +{workbench.meta.ahead}/-{workbench.meta.behind}</Badge
				>
			{/if}
			{#if workbench.meta.mergeHead || workbench.meta.rebaseHead || workbench.meta.cherryPickHead}
				<Badge variant="warning">{t('page.git.midOperation')}</Badge>
			{/if}
		{/if}
		<Button size="sm" variant="outline" onclick={() => void workbench.toggleTerminal()}>
			{workbench.terminalOpen ? t('page.git.hideTerminal') : t('page.git.terminal')}
		</Button>
		<Button size="sm" variant="outline" onclick={() => void gotoOpenInIde(workbench.selection)}>
			{t('page.git.openInIde')}
		</Button>
	{/snippet}

	<PageState
		loading={workbench.loading}
		error={workbench.loadError}
		empty={workbench.noRepo}
		emptyTitle={t('page.git.noRepoTitle')}
		emptyDescription={t('page.git.noRepoDesc')}
		skeleton="cards"
		onretry={() => void workbench.reload()}
	>
		<div
			bind:this={boardLayout}
			class="git-layout flex min-h-0 flex-1 flex-col gap-2 xl:h-full xl:flex-row"
			data-layout-focus={workbench.layoutFocus}
			style:--git-board-width={boardResize.cssValue}
		>
			<div class="git-board-pane min-h-0 shrink-0 xl:overflow-y-auto">
				<GitBoard {workbench} />
			</div>
			<ResizeHandle
				label={t('layout.sidebar.resize')}
				axis="x"
				step={20}
				class="hidden w-2 shrink-0 {workbench.layoutFocus === 'main' ? '' : 'xl:flex'}"
				pillClass="h-full w-px bg-border"
				onResize={onBoardResize}
				onReset={() => boardResize.reset()}
			/>
			<div class="git-main-pane min-h-0 min-w-0 flex-1 xl:overflow-y-auto">
				<GitMainView {workbench} />
			</div>
		</div>
		<div class="git-bottom mt-2 shrink-0 space-y-2 border-t border-border pt-2">
			<GitKeyInput {workbench} />
			<GitStatusBar {workbench} />
			{#if terminalMounted}
				<div class={workbench.terminalOpen ? '' : 'hidden'}>
					{#await import('#lib/components/domain/git/GitTerminalPanel.svelte') then module}
						<module.default {workbench} viewportStyle={terminalViewportStyle} />
					{/await}
				</div>
			{/if}
			{#if workbench.actionLog.length > 0}
				<GitCommandLog {workbench} />
			{/if}
		</div>
	</PageState>
</PageShell>

<GitActionDialogs {workbench} />

<style>
	/* Board width follows the drag handle; the focus mode widens the board
	 * or hands the whole row to the main view. */
	.git-board-pane {
		width: auto;
	}
	@media (min-width: 1280px) {
		.git-board-pane {
			width: var(--git-board-width, 33.333%);
		}
		.git-layout[data-layout-focus='board'] .git-board-pane {
			width: min(45%, calc(var(--git-board-width, 33.333%) * 1.4));
		}
		.git-layout[data-layout-focus='main'] .git-board-pane {
			display: none;
		}
	}
</style>
