<script lang="ts">
	import { tick } from 'svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import MonacoEditor from './MonacoEditor.svelte';
	import { lspSavedForPath } from '#lib/ide/lsp-providers';
	import FileDiffTab from './FileDiffTab.svelte';
	import CombinedDiffTab from './CombinedDiffTab.svelte';
	import { fileWebUrl } from '#lib/git/links';
	import IdeImagePreview from './IdeImagePreview.svelte';
	import IdeMarkdownPreview from './IdeMarkdownPreview.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import ContextMenu from '#lib/ui/components/ContextMenu.svelte';
	import DropdownMenu from '#lib/ui/components/DropdownMenu.svelte';
	import { connKeyOf, ide, type IdeConn } from '#lib/stores/ide.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import type { GutterMark } from '#lib/ide/git-diff-lines';
	import type { GitBadgeLevel } from '#lib/utils/git-badges';
	import type { FileDecoration } from '#lib/ide/file-decorations';
	import { iconForFile } from '#lib/ide/file-icons';
	import { fileNameOf, type DiffBase } from '#lib/ide/diff-tabs';
	import { isPreviewableImagePath, isSvgPath } from '#lib/utils/image-preview';
	import { isMarkdownPath } from '#lib/utils/markdown';
	import { t } from '#lib/i18n';

	interface Props {
		/** Pane rendered by this editor instance. Defaults to the focused pane. */
		paneId?: number;
		onRequestClose?: (conn: IdeConn, path: string) => void;
		gutterMarks?: GutterMark[];
		diffOverflow?: boolean;
		onOpenFullDiff?: () => void;
		onOpenInGit?: () => void;
		onCursorChange?: (cursor: { line: number; col: number } | null) => void;
	}

	let {
		paneId,
		onRequestClose,
		gutterMarks = [],
		diffOverflow = false,
		onOpenFullDiff,
		onOpenInGit,
		onCursorChange,
	}: Props = $props();

	/** The pane this instance shows. Falls back to the focused pane so the
	 * component keeps working in single-pane contexts. */
	const pane = $derived(ide.panes.find((p) => p.id === paneId) ?? ide.focusedPane());
	const paneTabs = $derived(
		pane.tabKeys
			.map((key) => ide.tabByKey(key))
			.filter((tab): tab is NonNullable<typeof tab> => Boolean(tab)),
	);
	const paneDiffs = $derived(
		pane.diffKeys
			.map((key) => ide.diffs.find((diff) => diff.key === key))
			.filter((diff): diff is NonNullable<typeof diff> => Boolean(diff)),
	);
	const activeKey = $derived(pane.activeKey);
	const activeDiffKey = $derived(pane.activeDiffKey);

	function diffTitle(path: string, base: DiffBase): string {
		const file = fileNameOf(path);
		if (base.kind === 'combined') return t('page.ide.diffTabCombined');
		if (base.kind === 'staged') return t('page.ide.diffTabStaged', { file });
		if (base.kind === 'commit')
			return t('page.ide.diffTabCommit', { file, sha: base.commit.slice(0, 7) });
		if (base.kind === 'range')
			return t('page.ide.diffTabRange', {
				file,
				from: base.from.slice(0, 7),
				to: base.to.slice(0, 7),
			});
		return t('page.ide.diffTabUnstaged', { file });
	}

	let cursor = $state<{ line: number; col: number } | null>(null);
	let activeMarkLine = $state<number | null>(null);
	let replaceRequest = $state<{ nonce: number; text: string } | null>(null);
	const activeMark = $derived(
		activeMarkLine === null
			? null
			: (gutterMarks.find((mark) => mark.line === activeMarkLine) ?? null),
	);
	let dragPath = $state<string | null>(null);
	let svgMode = $state<'preview' | 'source'>('preview');
	let markdownMode = $state<'source' | 'preview' | 'split'>('preview');
	let splitPct = $state(50);
	let splitContainer: HTMLElement | null = $state(null);
	let tabMenu = $state<{
		x: number;
		y: number;
		conn: IdeConn | null;
		path: string;
		kind: 'file' | 'diff';
		diffKey?: string;
	} | null>(null);

	const totalTabs = $derived(paneTabs.length + paneDiffs.length);

	const webLink = $derived.by(() => {
		const active = activeKey
			? (paneTabs.find((tab) => connKeyOf(tab.conn, tab.path) === activeKey) ?? null)
			: null;
		if (!active) return null;
		const meta = ide.gitMetaFor(active.conn);
		const refs = ide.gitShard(active.conn).refs;
		const remote = refs?.remotes.find((entry) => entry.name === 'origin') ?? refs?.remotes[0];
		const rev = meta?.head || meta?.branch || '';
		if (!remote?.url || !rev) return null;
		return fileWebUrl(remote.url, rev, active.path, cursor?.line ?? null);
	});

	const overflowItems = $derived.by(() => [
		...paneTabs.map((tab) => ({
			id: `file:${connKeyOf(tab.conn, tab.path)}`,
			label: fileName(tab.path),
			icon: iconForFile(tab.path),
			selected: connKeyOf(tab.conn, tab.path) === activeKey && activeDiffKey === null,
			onselect: () => {
				ide.setPaneActive(pane.id, connKeyOf(tab.conn, tab.path));
				cursor = null;
			},
		})),
		...paneDiffs.map((diff) => ({
			id: `diff:${diff.key}`,
			label: diffTitle(diff.path, diff.base),
			icon: diff.base.kind === 'combined' ? 'git-commit' : iconForFile(diff.path),
			selected: diff.key === activeDiffKey,
			onselect: () => {
				ide.setPaneActiveDiff(pane.id, diff.key);
				cursor = null;
			},
		})),
	]);

	const tabMenuItems = $derived.by(() => {
		if (!tabMenu) return [] as Array<{ id: string; label: string; danger?: boolean }>;
		const items: Array<{ id: string; label: string; danger?: boolean }> = [
			{ id: 'close', label: t('page.ide.closeTab') },
		];
		if (tabMenu.kind === 'file') {
			items.push(
				{ id: 'closeOthers', label: t('page.ide.closeOthers') },
				{ id: 'closeAll', label: t('page.ide.closeAll') },
			);
		}
		items.push({ id: 'copyPath', label: t('page.ide.copyPath') });
		if (tabMenu.kind === 'file') {
			items.push(
				{ id: 'reveal', label: t('page.ide.locateInTree') },
				{ id: 'viewDiff', label: t('page.ide.viewDiff') },
				{ id: 'fileHistory', label: t('page.ide.fileHistory') },
			);
		}
		return items;
	});

	function openTabMenu(
		event: MouseEvent,
		conn: IdeConn | null,
		path: string,
		kind: 'file' | 'diff',
		diffKey?: string,
	): void {
		event.preventDefault();
		tabMenu = { x: event.clientX, y: event.clientY, conn, path, kind, diffKey };
	}

	function copyPath(path: string): void {
		const write = navigator.clipboard?.writeText(path);
		if (write) {
			void write.catch(() => {
				toasts.error(t('page.ide.copyFailed'));
			});
		}
	}

	function runTabAction(id: string): void {
		const menu = tabMenu;
		tabMenu = null;
		if (!menu) return;
		ide.focusPane(pane.id);
		if (id === 'close') {
			if (menu.kind === 'diff' && menu.diffKey) ide.closeDiff(menu.diffKey);
			else if (menu.kind === 'file' && menu.conn !== null) onRequestClose?.(menu.conn, menu.path);
			return;
		}
		if (id === 'closeOthers') {
			if (menu.conn === null) return;
			const outcome = ide.closeOtherTabs(menu.path, menu.conn);
			if (outcome.kept > 0) toasts.warning(t('page.ide.closeOthersKept', { count: outcome.kept }));
			return;
		}
		if (id === 'closeAll') {
			if (menu.conn === null) return;
			const outcome = ide.closeAllTabs(menu.conn);
			if (outcome.kept > 0) toasts.warning(t('page.ide.closeAllKept', { count: outcome.kept }));
			return;
		}
		if (id === 'copyPath') {
			copyPath(menu.path);
			return;
		}
		if (id === 'reveal') {
			ide.setSidebarOpen(true);
			if (menu.conn !== null) ide.requestReveal(menu.path, menu.conn);
			return;
		}
		if (id === 'viewDiff') {
			if (menu.conn !== null)
				ide.openDiff({ path: menu.path, base: { kind: 'unstaged' }, conn: menu.conn });
			return;
		}
		if (id === 'fileHistory') {
			if (menu.conn !== null) ide.openFileHistory(menu.path, menu.conn);
		}
	}

	$effect(() => {
		void activeKey;
		void activeDiffKey;
		cursor = null;
		activeMarkLine = null;
		if (pane.id === ide.focusedPaneId) onCursorChange?.(null);
		svgMode = 'preview';
		markdownMode = 'preview';
		splitPct = 50;
	});

	$effect(() => {
		if (activeMarkLine !== null && !gutterMarks.some((mark) => mark.line === activeMarkLine)) {
			activeMarkLine = null;
		}
	});

	function markKindLabel(kind: GutterMark['kind']): string {
		if (kind === 'add') return t('page.ide.markAdded');
		if (kind === 'delete') return t('page.ide.markDeleted');
		return t('page.ide.markChanged');
	}

	function onGutterClick(line: number): void {
		const hit = gutterMarks.find((mark) => mark.line === line);
		activeMarkLine = hit ? (activeMarkLine === hit.line ? null : hit.line) : null;
	}

	function stepMark(direction: 1 | -1): void {
		if (gutterMarks.length === 0) return;
		const current = gutterMarks.findIndex((mark) => mark.line === activeMarkLine);
		const nextIndex =
			current < 0
				? direction > 0
					? 0
					: gutterMarks.length - 1
				: (current + direction + gutterMarks.length) % gutterMarks.length;
		activeMarkLine = gutterMarks[nextIndex]?.line ?? null;
	}

	function revertMark(mark: GutterMark): void {
		const active = ide.active();
		if (!active || active.isBinary || active.truncated) return;
		const lines = active.content === '' ? [] : active.content.split('\n');
		const start = Math.max(0, mark.newStart - 1);
		const count = Math.max(0, mark.newEnd - mark.newStart + 1);
		const next = [
			...lines.slice(0, start),
			...mark.originalLines,
			...lines.slice(start + count),
		].join('\n');
		// Applied through Monaco as one undoable edit; onChange updates the store.
		replaceRequest = { nonce: (replaceRequest?.nonce ?? 0) + 1, text: next };
	}

	function onSplitResize(delta: number): void {
		const width = splitContainer?.clientWidth ?? 0;
		if (width <= 0) return;
		splitPct = Math.min(80, Math.max(20, splitPct + (delta / width) * 100));
	}

	function fileName(path: string): string {
		return path.split('/').pop() ?? path;
	}

	function gitLabel(level: GitBadgeLevel): string {
		switch (level) {
			case 'added':
				return t('page.ide.badgeAdded');
			case 'modified':
				return t('page.ide.badgeModified');
			case 'deleted':
				return t('page.ide.badgeDeleted');
			case 'renamed':
				return t('page.ide.badgeRenamed');
			case 'conflicted':
				return t('page.ide.badgeConflicted');
			case 'untracked':
				return t('page.ide.badgeUntracked');
		}
	}

	function tabTooltip(path: string, decoration: FileDecoration | null, dirty: boolean): string {
		if (!decoration) return dirty ? `${path} \u00B7 ${t('page.ide.unsaved')}` : path;
		const parts: string[] = [];
		if (decoration.git) parts.push(gitLabel(decoration.git));
		if (decoration.errors > 0)
			parts.push(t('page.ide.problemErrors', { count: decoration.errors }));
		else if (decoration.warnings > 0)
			parts.push(t('page.ide.problemWarnings', { count: decoration.warnings }));
		if (dirty) parts.push(t('page.ide.unsaved'));
		return parts.length > 0 ? `${path} \u00B7 ${parts.join(' \u00B7 ')}` : path;
	}

	function isConflictError(message: string | null): boolean {
		if (!message) return false;
		const lower = message.toLowerCase();
		return lower.includes('changed on disk') || lower.includes('conflict');
	}

	async function forceSave(conn: IdeConn, path: string): Promise<void> {
		const ok = await ide.saveFile(path, true, conn);
		if (ok) lspSavedForPath(conn, path);
	}

	function onDragStart(key: string, event: DragEvent): void {
		dragPath = key;
		if (event.dataTransfer) {
			event.dataTransfer.effectAllowed = 'move';
			try {
				event.dataTransfer.setData('text/plain', key);
			} catch {
				// Drag payload is best-effort.
			}
		}
	}

	function onTabDrop(key: string, event: DragEvent): void {
		event.preventDefault();
		const from =
			dragPath ??
			(() => {
				try {
					return event.dataTransfer?.getData('text/plain') ?? null;
				} catch {
					return null;
				}
			})();
		dragPath = null;
		if (!from || from === key) return;
		ide.focusPane(pane.id);
		ide.moveTab(from, key);
		void tick();
	}
</script>

<div class="flex h-full min-h-0 flex-col" role="presentation">
	{#if paneTabs.length === 0 && paneDiffs.length === 0}
		<div class="flex flex-1 items-center justify-center px-6 text-center">
			<div class="max-w-sm space-y-2">
				<p class="text-body font-medium">{t('page.ide.noFileOpen')}</p>
				<p class="text-caption text-muted-foreground">{t('page.ide.noFileOpenDesc')}</p>
			</div>
		</div>
	{:else}
		<div
			class="flex items-center gap-1 overflow-x-auto border-b border-border px-2 py-1"
			role="tablist"
		>
			{#each paneTabs as tab (tab.path)}
				{@const dirty = tab.content !== tab.original}
				{@const decoration = ide.fileDecoration(tab.conn, tab.path)}
				{@const tooltip = tab.preview
					? `${tab.path} (${t('page.ide.previewHint')})`
					: tabTooltip(tab.path, decoration, dirty)}
				<div
					role="tab"
					tabindex={0}
					aria-selected={activeKey === connKeyOf(tab.conn, tab.path) && activeDiffKey === null}
					draggable="true"
					ondragstart={(e) => onDragStart(connKeyOf(tab.conn, tab.path), e)}
					ondragover={(e) => e.preventDefault()}
					ondrop={(e) => onTabDrop(connKeyOf(tab.conn, tab.path), e)}
					oncontextmenu={(e) => openTabMenu(e, tab.conn, tab.path, 'file')}
					class="flex shrink-0 items-center gap-1 rounded-md border px-2 py-1 text-caption {activeKey ===
						connKeyOf(tab.conn, tab.path) && activeDiffKey === null
						? 'border-primary bg-primary/10'
						: 'border-border bg-muted/40'}"
				>
					<Icon name={iconForFile(tab.path)} size="sm" class="shrink-0 text-muted-foreground" />
					<button
						type="button"
						class="max-w-44 cursor-pointer truncate hover:text-foreground {tab.preview
							? 'italic opacity-70'
							: ''} {decoration?.textClass ?? ''}"
						title={tooltip}
						aria-label={tooltip}
						onclick={() => {
							ide.focusPane(pane.id);
							ide.setPaneActive(pane.id, tab.path);
							cursor = null;
						}}
						ondblclick={() => {
							tab.preview = false;
						}}
					>
						{fileName(tab.path)}{dirty ? ' •' : ''}{#if decoration?.letter}<span
								class="ml-1 font-mono font-semibold {decoration.letterClass}"
								>{decoration.letter}</span
							>{:else if decoration?.hasErrors || decoration?.hasWarnings}<span
								class="ml-1 font-mono font-semibold {decoration.letterClass}">●</span
							>{/if}
					</button>
					<IconButton
						icon="x"
						label={t('page.ide.closeTab')}
						compact
						variant="ghost"
						onclick={() => onRequestClose?.(tab.conn, tab.path)}
					/>
				</div>
			{/each}
			{#each paneDiffs as diff (diff.key)}
				{@const dirty = diff.base.kind === 'unstaged' && ide.isDirty(diff.conn, diff.path)}
				{@const diffDecoration = ide.fileDecoration(diff.conn, diff.path)}
				<div
					role="tab"
					tabindex={0}
					aria-selected={activeDiffKey === diff.key}
					oncontextmenu={(e) => openTabMenu(e, diff.conn, diff.path, 'diff', diff.key)}
					class="flex shrink-0 items-center gap-1 rounded-md border px-2 py-1 text-caption {activeDiffKey ===
					diff.key
						? 'border-primary bg-primary/10'
						: 'border-dashed border-border bg-muted/40'}"
				>
					<Icon
						name={diff.base.kind === 'combined' ? 'git-commit' : iconForFile(diff.path)}
						size="sm"
						class="shrink-0 text-muted-foreground"
					/>
					<button
						type="button"
						class="max-w-44 cursor-pointer truncate hover:text-foreground {diff.preview
							? 'italic opacity-70'
							: ''} {diffDecoration?.textClass ?? ''}"
						title={tabTooltip(diff.path, diffDecoration, dirty)}
						onclick={() => {
							ide.focusPane(pane.id);
							ide.setPaneActiveDiff(pane.id, diff.key);
							cursor = null;
						}}
						ondblclick={() => ide.pinDiff(diff.key)}
					>
						{diffTitle(diff.path, diff.base)}{dirty ? ' •' : ''}{#if diffDecoration?.letter}<span
								class="ml-1 font-mono font-semibold {diffDecoration.letterClass}"
								>{diffDecoration.letter}</span
							>{/if}
					</button>
					<IconButton
						icon="x"
						label={t('page.ide.closeTab')}
						compact
						variant="ghost"
						onclick={() => ide.closeDiff(diff.key)}
					/>
				</div>
			{/each}
			<IconButton
				icon="history"
				label={t('page.ide.reopenClosed')}
				compact
				variant="ghost"
				disabled={ide.recentlyClosed.length === 0}
				onclick={() => {
					ide.focusPane(pane.id);
					if (!ide.reopenClosed()) toasts.info(t('page.ide.noClosedTab'));
				}}
			/>
			<span class="mx-0.5 h-4 w-px shrink-0 bg-border" aria-hidden="true"></span>
			<IconButton
				icon="split-right"
				label={t('page.ide.splitEditorRight')}
				compact
				variant="ghost"
				onclick={() => ide.splitPane('x')}
			/>
			<IconButton
				icon="split-down"
				label={t('page.ide.splitEditorDown')}
				compact
				variant="ghost"
				onclick={() => ide.splitPane('y')}
			/>
			{#if ide.panes.length > 1}
				<IconButton
					icon="unsplit"
					label={t('page.ide.closeEditorGroup')}
					compact
					variant="ghost"
					onclick={() => ide.closePane(pane.id)}
				/>
			{/if}
			{#if totalTabs > 6}
				<DropdownMenu items={overflowItems} label={t('page.ide.moreTabs')} width="16rem">
					{#snippet trigger()}
						<Icon name="chevron-down" size="sm" class="text-muted-foreground" />
					{/snippet}
				</DropdownMenu>
			{/if}
			{#if ide.dirtyPaths.length > 0}
				<Button size="sm" variant="ghost" onclick={() => void ide.saveAll()}>
					{t('page.ide.saveAll')}
				</Button>
			{/if}
		</div>

		{@const diff = activeDiffKey ? (paneDiffs.find((d) => d.key === activeDiffKey) ?? null) : null}
		{#if diff}
			<div class="min-h-0 flex-1">
				{#if diff.base.kind === 'combined'}
					<CombinedDiffTab
						diffKey={diff.key}
						paneId={pane.id}
						base={diff.base}
						conn={diff.conn}
						{onOpenInGit}
					/>
				{:else}
					<FileDiffTab
						diffKey={diff.key}
						paneId={pane.id}
						path={diff.path}
						base={diff.base}
						conn={diff.conn}
						{onOpenInGit}
					/>
				{/if}
			</div>
		{:else}
			{@const active = activeKey
				? (paneTabs.find((tab) => connKeyOf(tab.conn, tab.path) === activeKey) ?? null)
				: null}
			{#if active}
				<div class="flex min-h-0 flex-1 flex-col">
					{#if active.loading}
						<p class="p-4 text-caption text-muted-foreground">{t('common.loading')}</p>
					{:else if active.error && !active.content}
						<div class="space-y-2 p-4">
							<p class="text-body text-destructive">{active.error}</p>
							<div class="flex flex-wrap gap-2">
								<Button
									size="sm"
									variant="outline"
									onclick={() => void ide.loadFile(active.path, false, active.conn)}
								>
									{t('common.retry')}
								</Button>
								{#if isConflictError(active.error)}
									<Button
										size="sm"
										variant="outline"
										onclick={() => void forceSave(active.conn, active.path)}
									>
										{t('page.ide.overwrite')}
									</Button>
								{/if}
							</div>
						</div>
					{:else if active.isBinary}
						{#if isPreviewableImagePath(active.path)}
							<div class="min-h-0 flex-1">
								<IdeImagePreview path={active.path} />
							</div>
						{:else}
							<div class="space-y-2 p-4">
								<p class="text-body font-medium">{t('page.ide.binaryTitle')}</p>
								<p class="text-caption text-muted-foreground">{t('page.ide.binaryDesc')}</p>
							</div>
						{/if}
					{:else}
						{#if active.error}
							<div
								class="flex flex-wrap items-center gap-2 border-b border-destructive/30 bg-destructive/10 px-3 py-1 text-micro text-destructive"
							>
								<span class="min-w-0 flex-1">{active.error}</span>
								{#if isConflictError(active.error)}
									<button
										type="button"
										class="cursor-pointer underline hover:no-underline"
										onclick={() => void ide.loadFile(active.path, false, active.conn)}
									>
										{t('page.ide.reloadFile')}
									</button>
									<button
										type="button"
										class="cursor-pointer underline hover:no-underline"
										onclick={() => void forceSave(active.conn, active.path)}
									>
										{t('page.ide.overwrite')}
									</button>
								{/if}
							</div>
						{/if}
						{#if active.truncated}
							<p class="border-b border-warning/30 bg-warning/10 px-3 py-1 text-micro text-warning">
								{t('domain.files.truncatedPath', { path: active.path })}
							</p>
						{/if}
						{#if diffOverflow}
							<div
								class="flex flex-wrap items-center gap-2 border-b border-warning/30 bg-warning/10 px-3 py-1 text-micro text-warning"
							>
								<span class="min-w-0 flex-1">{t('page.ide.diffOverflow')}</span>
								<button
									type="button"
									class="cursor-pointer underline hover:no-underline"
									onclick={() => onOpenFullDiff?.()}
								>
									{t('page.ide.viewDiff')}
								</button>
							</div>
						{/if}
						{#if isSvgPath(active.path)}
							<div class="flex items-center gap-2 border-b border-border px-2 py-1">
								<Segmented
									items={[
										{ id: 'preview', label: () => t('page.ide.previewView') },
										{ id: 'source', label: () => t('page.ide.sourceView') },
									]}
									bind:value={svgMode}
									size="sm"
								/>
								<span class="min-w-0 flex-1 truncate text-micro text-muted-foreground">
									{active.path}
								</span>
							</div>
						{:else if isMarkdownPath(active.path)}
							<div class="flex items-center gap-2 border-b border-border px-2 py-1">
								<Segmented
									items={[
										{ id: 'source', label: () => t('page.ide.sourceView') },
										{ id: 'preview', label: () => t('page.ide.previewView') },
										{ id: 'split', label: () => t('page.ide.splitView') },
									]}
									bind:value={markdownMode}
									size="sm"
								/>
								<span class="min-w-0 flex-1 truncate text-micro text-muted-foreground">
									{active.path}
								</span>
							</div>
						{/if}
						{#snippet editorPane()}
							<div class="relative h-full min-h-0">
								<MonacoEditor
									filePath={active.path}
									conn={active.conn}
									paneId={pane.id}
									value={active.content}
									language={active.language}
									readOnly={active.truncated}
									contentReady={!active.loading}
									{gutterMarks}
									{replaceRequest}
									revealLine={ide.pendingReveal?.path === active.path
										? (ide.pendingReveal.line ?? null)
										: (activeMark?.line ?? null)}
									revealCol={ide.pendingReveal?.path === active.path
										? (ide.pendingReveal.col ?? null)
										: activeMark
											? 1
											: null}
									onChange={(next) => ide.updateContent(active.path, next, active.conn)}
									onSave={async () => {
										if (!active.isBinary && !active.saving)
											return ide.saveFile(active.path, false, active.conn);
									}}
									{onGutterClick}
									onCursor={(line, col) => {
										if (
											pane.id === ide.focusedPaneId &&
											activeKey === connKeyOf(active.conn, active.path)
										) {
											cursor = { line, col };
											onCursorChange?.(cursor);
										}
									}}
								/>
								{#if activeMark}
									<div
										role="presentation"
										class="absolute right-3 top-3 z-canvas-float w-72 max-w-[calc(100%-1.5rem)] surface-float p-2 text-micro"
										onmousedown={(event) => event.preventDefault()}
									>
										<div class="flex items-center gap-1">
											<span class="min-w-0 flex-1 truncate font-medium">
												{markKindLabel(activeMark.kind)} +{activeMark.currentLines.length} −{activeMark
													.originalLines.length}
											</span>
											<IconButton
												icon="chevron-up"
												label={t('page.ide.prevChange')}
												compact
												variant="ghost"
												onclick={() => stepMark(-1)}
											/>
											<IconButton
												icon="chevron-down"
												label={t('page.ide.nextChange')}
												compact
												variant="ghost"
												onclick={() => stepMark(1)}
											/>
											<IconButton
												icon="x"
												label={t('common.close')}
												compact
												variant="ghost"
												onclick={() => (activeMarkLine = null)}
											/>
										</div>
										{#if activeMark.originalLines.length > 0}
											<div
												class="mt-1 max-h-40 overflow-y-auto rounded bg-muted/40 p-1 font-mono text-micro"
											>
												{#each activeMark.originalLines.slice(0, 8) as line, index (index)}
													<div class="whitespace-pre-wrap text-destructive">
														<span class="pr-2 text-muted-foreground"
															>{activeMark.oldStart + index}</span
														>{line}
													</div>
												{/each}
												{#if activeMark.originalLines.length > 8}
													<div class="text-muted-foreground">…</div>
												{/if}
											</div>
										{/if}
										<div class="mt-1 flex items-center gap-1">
											{#if !active.truncated}
												<Button size="sm" variant="outline" onclick={() => revertMark(activeMark)}>
													{t('page.ide.markRevert')}
												</Button>
											{/if}
											<span class="flex-1"></span>
											<Button size="sm" variant="ghost" onclick={() => onOpenFullDiff?.()}>
												{t('page.ide.viewDiff')}
											</Button>
										</div>
									</div>
								{/if}
							</div>
						{/snippet}
						{#if isMarkdownPath(active.path)}
							{#if markdownMode === 'preview'}
								<div class="flex min-h-0 flex-1 flex-col">
									{#key active.path}
										<IdeMarkdownPreview content={active.content} docPath={active.path} />
									{/key}
								</div>
							{:else if markdownMode === 'split'}
								<div class="flex min-h-0 flex-1" bind:this={splitContainer}>
									<div class="flex min-h-0 min-w-0 flex-col" style="width: {splitPct}%">
										{@render editorPane()}
									</div>
									<ResizeHandle
										label={t('page.ide.splitView')}
										axis="x"
										class="w-2 shrink-0 text-muted-foreground hover:text-foreground"
										pillClass="h-16 w-1 bg-border"
										onResize={onSplitResize}
										onReset={() => (splitPct = 50)}
									/>
									<div class="flex min-h-0 min-w-0 flex-1 flex-col">
										{#key active.path}
											<IdeMarkdownPreview content={active.content} docPath={active.path} />
										{/key}
									</div>
								</div>
							{:else}
								<div class="min-h-0 flex-1">
									{@render editorPane()}
								</div>
							{/if}
						{:else}
							<div class="min-h-0 flex-1">
								{#if isSvgPath(active.path) && svgMode === 'preview'}
									<IdeImagePreview path={active.path} svgText={active.content} />
								{:else}
									{@render editorPane()}
								{/if}
							</div>
						{/if}
						<div
							class="flex items-center justify-between gap-2 border-t border-border px-3 py-1 text-micro text-muted-foreground"
						>
							<span class="min-w-0 flex-1 truncate">{active.path} · {active.language}</span>
							{#if webLink}
								<a
									class="inline-flex shrink-0 items-center gap-1 hover:text-foreground"
									href={webLink}
									target="_blank"
									rel="noopener noreferrer"
									title={t('page.ide.openOnWeb')}
								>
									<Icon name="external-link" size="xs" />
									<span>{t('page.ide.openOnWeb')}</span>
								</a>
							{/if}
							<span class="shrink-0 tabular-nums">
								{cursor && activeKey === connKeyOf(active.conn, active.path)
									? `${cursor.line}:${cursor.col} · `
									: ''}
								{#if active.saving}
									{t('page.ide.saving')}
								{:else if active.content !== active.original}
									{t('page.ide.unsaved')}
								{:else}
									{t('page.ide.saved')}
								{/if}
							</span>
						</div>
					{/if}
				</div>
			{/if}
		{/if}
	{/if}
</div>

{#if tabMenu}
	<ContextMenu
		x={tabMenu.x}
		y={tabMenu.y}
		title={t('page.ide.tabMenuTitle')}
		items={tabMenuItems}
		onaction={runTabAction}
		onclose={() => (tabMenu = null)}
	/>
{/if}
