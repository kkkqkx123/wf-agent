<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import TuiPanel from '#lib/ui/components/TuiPanel.svelte';
	import DiffView from '#lib/ui/components/DiffView.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import { git as gitStore } from '#lib/stores/git.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import type { GitWorkbench, MainViewMode } from '#lib/git/workbench.svelte';
	import { selectableIndices } from '#lib/git/workbench.svelte';
	import { parseConflictBlocks } from '#lib/git/conflicts';
	import type { DiffFile, DiffLine } from '#lib/types/diff';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { isUntrackedFile } from '#lib/utils/git-badges';
	import { diffFilesToText, diffHunkToText } from '#lib/types/diff';
	import { buildIdeUrl } from '#lib/utils/ide-url';
	import { goto } from '$app/navigation';
	import { t } from '#lib/i18n';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();

	let modeItems = $derived.by(() => {
		if (workbench.panel === 'files' || workbench.panel === 'conflicts') {
			return [
				{ id: 'diff', label: t('domain.git.viewDiff') },
				{ id: 'staging', label: t('domain.git.viewStaging') },
				{ id: 'blame', label: t('domain.git.viewBlame') },
			];
		}
		if (workbench.panel === 'commits') {
			return [
				{ id: 'diff', label: t('domain.git.viewDiff') },
				{ id: 'commitFiles', label: t('domain.git.viewCommitFiles') },
			];
		}
		return [{ id: 'diff', label: t('domain.git.viewDiff') }];
	});

	let selectedPath = $derived(gitStore.selectedFile);
	let selectedCommit = $derived(gitStore.selectedCommit);

	/** Conflict headers stay navigable as a list, but the selected file leads. */
	let orderedConflicts = $derived.by(() => {
		const list = workbench.visibleConflicts;
		if (!selectedPath || !workbench.isSelectedConflicted) return list;
		const head = list.filter((entry) => entry.path === selectedPath);
		if (head.length === 0) return list;
		const rest = list.filter((entry) => entry.path !== selectedPath);
		return [...head, ...rest];
	});

	let showWhitespace = $state(false);

	let blockChoices = $state<Record<string, Record<number, 'ours' | 'theirs'>>>({});

	function blocksFor(path: string) {
		const file = workbench.diff.find((entry) => entry.path === path);
		if (!file) return [];
		return parseConflictBlocks(file.lines);
	}

	function chooseBlock(path: string, block: number, side: 'ours' | 'theirs'): void {
		blockChoices = { ...blockChoices, [path]: { ...(blockChoices[path] ?? {}), [block]: side } };
		void workbench.resolveConflictBlock(path, block, side);
	}

	function whitespaceText(text: string): string {
		if (!showWhitespace) return text;
		return text.replace(/ /g, '\u00b7').replace(/\t/g, '\u2192\t');
	}

	function hunkCount(file: DiffFile): number {
		return file.lines.filter((l) => l.type === 'meta').length;
	}

	function splitHunks(file: DiffFile): { header: string; rows: DiffLine[] }[] {
		const out: { header: string; rows: DiffLine[] }[] = [];
		let current: { header: string; rows: DiffLine[] } | null = null;
		for (const line of file.lines) {
			if (line.type === 'meta') {
				if (current) out.push(current);
				current = { header: line.text, rows: [] };
			} else if (current) {
				current.rows.push(line);
			}
		}
		if (current) out.push(current);
		return out;
	}

	let lastAnchor = $state<{
		path: string;
		side: 'unstaged' | 'staged';
		hunk: number;
		index: number;
	} | null>(null);

	let copiedHunkKey = $state<string | null>(null);
	let hunkCopyTimer: ReturnType<typeof setTimeout> | null = null;

	function fileTitle(file: DiffFile): string {
		const counts = `+${file.additions}/-${file.deletions}`;
		const suffix = file.truncated ? ' · truncated' : '';
		return `${file.path} (${counts})${suffix}`;
	}

	function hasVisibleLines(files: DiffFile[], path?: string): boolean {
		return files.some((file) => {
			if (path && file.path !== path) return false;
			if (file.binary) return true;
			return file.lines.length > 0;
		});
	}

	let hasVisibleDiff = $derived.by(() => {
		if (workbench.viewMode === 'staging') {
			if (!selectedPath) return false;
			return (
				hasVisibleLines(workbench.diff, selectedPath) ||
				hasVisibleLines(workbench.stagedDiff, selectedPath)
			);
		}
		return hasVisibleLines(workbench.diff);
	});

	function visibleBlocks(): Array<{ title?: string; file: DiffFile }> {
		if (workbench.viewMode === 'staging' && selectedPath) {
			const stagePath = selectedPath;
			const blocks: Array<{ title?: string; file: DiffFile }> = [];
			for (const file of workbench.diff) {
				if (file.path !== stagePath) continue;
				blocks.push({
					title: `${t('domain.git.unstaged')} · ${fileTitle(file)}`,
					file,
				});
			}
			for (const file of workbench.stagedDiff) {
				if (file.path !== stagePath) continue;
				blocks.push({
					title: `${t('domain.git.stagedDiff')} · ${fileTitle(file)}`,
					file,
				});
			}
			return blocks;
		}
		return workbench.diff.map((file) => ({ title: fileTitle(file), file }));
	}

	async function copyVisibleDiff(): Promise<void> {
		const text = diffFilesToText(visibleBlocks());
		if (!text) return;
		if (await copyPlainText(text)) {
			toasts.success(t('common.copied'));
		} else {
			toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
		}
	}

	async function copyHunk(
		section: string,
		file: DiffFile,
		hunkIndex: number,
		header: string,
		rows: DiffLine[],
	): Promise<void> {
		const text = `${fileTitle(file)}\n${diffHunkToText(header, rows)}`;
		if (await copyPlainText(text)) {
			copiedHunkKey = `${section}:${file.path}:${hunkIndex}`;
			if (hunkCopyTimer) clearTimeout(hunkCopyTimer);
			hunkCopyTimer = setTimeout(() => (copiedHunkKey = null), 1200);
		} else {
			toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
		}
	}

	function onLineClick(
		path: string,
		side: 'unstaged' | 'staged',
		hunkIndex: number,
		lineIndex: number,
		selectable: number[],
		event: MouseEvent,
	): void {
		if (
			event.shiftKey &&
			lastAnchor &&
			lastAnchor.path === path &&
			lastAnchor.side === side &&
			lastAnchor.hunk === hunkIndex
		) {
			workbench.selectRange(path, side, hunkIndex, lastAnchor.index, lineIndex, selectable);
		} else {
			workbench.toggleLine(path, side, hunkIndex, lineIndex);
			lastAnchor = { path, side, hunk: hunkIndex, index: lineIndex };
		}
	}
</script>

<TuiPanel
	id="git-main"
	class="min-h-full"
	title={t('domain.git.mainViewTitle')}
	description={workbench.selection
		? t('domain.git.selected', { selection: workbench.selection })
		: t('domain.git.mainViewDescription')}
	focused={workbench.panel === 'commits' ||
		workbench.panel === 'remoteBranches' ||
		workbench.panel === 'files' ||
		workbench.panel === 'conflicts'}
>
	{#snippet actions()}
		<IconButton
			icon="chevron-left"
			label={t('domain.git.backToBoard')}
			class="lg:hidden"
			onclick={() => workbench.hideDetail(true)}
		/>
		<IconButton
			icon="copy"
			label={t('domain.git.copyDiff')}
			disabled={!hasVisibleDiff}
			onclick={() => void copyVisibleDiff()}
		/>
		<IconButton
			icon={showWhitespace ? 'eye-off' : 'eye'}
			label={showWhitespace ? 'Hide whitespace' : 'Show whitespace'}
			active={showWhitespace}
			onclick={() => (showWhitespace = !showWhitespace)}
		/>
	{/snippet}
	{#if workbench.isMidOperation}
		<div
			class="mb-2 flex flex-wrap items-center gap-1 rounded-md border border-warning/40 bg-warning/5 px-2 py-1 font-mono text-micro text-warning"
		>
			<span class="mr-1">{t('page.git.midOperation')} · {t('domain.git.conflictPending')}</span>
			{#if workbench.midOperationKind === 'merge'}
				<Button
					size="sm"
					variant="outline"
					onclick={() => void workbench.runActionId('merge.continue')}
					>{t('domain.git.continueMerge')}</Button
				>
				<Button size="sm" variant="ghost" onclick={() => void workbench.runActionId('merge.abort')}
					>{t('domain.git.abortMerge')}</Button
				>
			{:else if workbench.midOperationKind === 'rebase'}
				<Button
					size="sm"
					variant="outline"
					onclick={() => void workbench.runActionId('rebase.continue')}
					>{t('domain.git.continueRebase')}</Button
				>
				<Button size="sm" variant="ghost" onclick={() => void workbench.runActionId('rebase.skip')}
					>{t('domain.git.skipRebase')}</Button
				>
				<Button size="sm" variant="ghost" onclick={() => void workbench.runActionId('rebase.abort')}
					>{t('domain.git.abortRebase')}</Button
				>
			{:else if workbench.midOperationKind === 'cherry-pick'}
				<Button
					size="sm"
					variant="outline"
					onclick={() => void workbench.runActionId('cherry-pick.continue')}
					>{t('domain.git.continueCherryPick')}</Button
				>
				<Button
					size="sm"
					variant="ghost"
					onclick={() => void workbench.runActionId('cherry-pick.skip')}
					>{t('domain.git.skipCherryPick')}</Button
				>
				<Button
					size="sm"
					variant="ghost"
					onclick={() => void workbench.runActionId('cherry-pick.abort')}
					>{t('domain.git.abortCherryPick')}</Button
				>
			{:else if workbench.midOperationKind === 'revert'}
				<Button
					size="sm"
					variant="outline"
					onclick={() => void workbench.runActionId('revert.continue')}
					>{t('domain.git.continueRevert')}</Button
				>
				<Button
					size="sm"
					variant="ghost"
					onclick={() => void workbench.runActionId('revert.skip')}
					>{t('domain.git.skipRevert')}</Button
				>
				<Button
					size="sm"
					variant="ghost"
					onclick={() => void workbench.runActionId('revert.abort')}
					>{t('domain.git.abortRevert')}</Button
				>
			{/if}
		</div>
	{/if}
	{#if modeItems.length > 1}
		<div class="mb-2">
			<Segmented
				size="sm"
				items={modeItems}
				value={workbench.viewMode}
				onchange={(id) => workbench.setViewMode(id as MainViewMode)}
			/>
		</div>
	{/if}

	{#if (workbench.panel === 'files' || workbench.panel === 'conflicts') && workbench.visibleConflicts.length > 0 && (!selectedPath || workbench.isSelectedConflicted)}
		<div class="mb-2 rounded-md border border-destructive/40 bg-destructive/5 px-2 py-1.5">
			<p class="font-mono text-micro text-muted-foreground">
				{t('domain.git.conflictDescription')}
			</p>
			{#if workbench.isMidOperation}
				<p class="mt-0.5 font-mono text-micro text-warning">
					{t('page.git.midOperation')} · {t('domain.git.conflictPending')}
				</p>
			{:else}
				<p class="mt-0.5 font-mono text-micro text-muted-foreground">
					{t('domain.git.conflictPending')}
				</p>
			{/if}
			<ul class="mt-1 space-y-2">
				{#each orderedConflicts as conflict (conflict.path)}
					{@const blocks = blocksFor(conflict.path)}
					<li class="space-y-1">
						<div class="flex flex-wrap items-center gap-1">
							<button
								type="button"
								onclick={() => void workbench.selectFile(conflict.path, false)}
								title={conflict.path}
								class="min-w-0 flex-1 truncate px-1 py-0.5 text-left font-mono text-micro font-semibold text-destructive hover:bg-[hsl(var(--state-hover))]"
							>
								{conflict.path}
							</button>
							<Button
								size="sm"
								variant="outline"
								disabled={gitStore.busy}
								data-main-focus="conflict-resolve"
								onclick={() => void workbench.acceptOurs(conflict.path)}
							>
								{t('domain.git.acceptOurs')}
							</Button>
							<Button
								size="sm"
								variant="outline"
								disabled={gitStore.busy}
								onclick={() => void workbench.acceptTheirs(conflict.path)}
							>
								{t('domain.git.acceptTheirs')}
							</Button>
							<Button
								size="sm"
								variant="ghost"
								disabled={gitStore.busy}
								title={t('page.git.openInIde')}
								onclick={() => void goto(buildIdeUrl(conflict.path, blocks[0]?.startLine ?? null))}
								>{t('page.git.openInIde')}</Button
							>
						</div>
						{#each blocks as block (block.index)}
							<div class="ml-1 rounded border border-border bg-card px-1.5 py-1">
								<p class="font-mono text-micro text-muted-foreground">
									{t('domain.git.lineRange', {
										start: block.startLine,
										end: block.endLine,
									})}
								</p>
								<div class="mt-1 grid gap-1 sm:grid-cols-2">
									{#if block.hasBase}
										<div class="rounded bg-muted/40 px-1 py-0.5 sm:col-span-2">
											<p class="font-mono text-micro text-muted-foreground">
												{t('domain.git.conflictBase')} · {t('domain.git.lineRange', {
													start: block.baseStart,
													end: block.baseEnd,
												})}
											</p>
											{#each block.baseLines as line, lineIndex (lineIndex)}
												<p class="truncate font-mono text-micro text-muted-foreground" title={line}>
													{line}
												</p>
											{/each}
										</div>
									{/if}
									<div class="rounded bg-success/5 px-1 py-0.5">
										<p class="font-mono text-micro text-muted-foreground">
											{t('domain.git.lineRange', {
												start: block.oursStart,
												end: block.oursEnd,
											})}
										</p>
										{#each block.oursLines as line, lineIndex (lineIndex)}
											<p class="truncate font-mono text-micro text-foreground" title={line}>
												{line}
											</p>
										{/each}
										<div class="mt-1">
											<Button
												size="sm"
												variant="outline"
												active={blockChoices[conflict.path]?.[block.index] === 'ours'}
												disabled={gitStore.busy}
												onclick={() => chooseBlock(conflict.path, block.index, 'ours')}
											>
												{t('domain.git.acceptOurs')}
											</Button>
										</div>
									</div>
									<div class="rounded bg-info/5 px-1 py-0.5">
										<p class="font-mono text-micro text-muted-foreground">
											{t('domain.git.lineRange', {
												start: block.theirsStart,
												end: block.theirsEnd,
											})}
										</p>
										{#each block.theirsLines as line, lineIndex (lineIndex)}
											<p class="truncate font-mono text-micro text-foreground" title={line}>
												{line}
											</p>
										{/each}
										<div class="mt-1">
											<Button
												size="sm"
												variant="outline"
												active={blockChoices[conflict.path]?.[block.index] === 'theirs'}
												disabled={gitStore.busy}
												onclick={() => chooseBlock(conflict.path, block.index, 'theirs')}
											>
												{t('domain.git.acceptTheirs')}
											</Button>
										</div>
									</div>
								</div>
							</div>
						{/each}
					</li>
				{/each}
			</ul>
			<div class="mt-1.5">
				<Button
					size="sm"
					variant="ghost"
					disabled={gitStore.busy}
					onclick={() => void workbench.toggleTerminal()}
				>
					{t('domain.git.openTerminal')}
				</Button>
			</div>
		</div>
	{:else if workbench.viewMode === 'staging'}
		{#if workbench.isMidOperation}
			<p class="mb-1 font-mono text-micro text-warning">
				{t('domain.git.midOpStagingReadonly')}
			</p>
		{/if}
		{#if !selectedPath}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.noSelectionStaging')}</p>
		{:else}
			{@const stagePath = selectedPath}
			<div class="mb-2 flex flex-wrap gap-1">
				<Button
					size="sm"
					variant="outline"
					disabled={gitStore.busy || workbench.selectionSize === 0}
					data-main-focus="stage-selected"
					onclick={() => void workbench.stageSelected(stagePath)}
				>
					{t('domain.git.stageSelected')}
					{#if workbench.selectionSize > 0}({workbench.selectionSize}){/if}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={gitStore.busy || workbench.selectionSize === 0}
					onclick={() => void workbench.unstageSelected(stagePath)}
				>
					{t('domain.git.unstageSelected')}
				</Button>
				<Button
					size="sm"
					variant="ghost"
					disabled={gitStore.busy}
					onclick={() => workbench.selectAllForFile(stagePath)}
				>
					{t('domain.git.selectAllLines')}
				</Button>
				<Button
					size="sm"
					variant="ghost"
					disabled={gitStore.busy || workbench.selectionSize === 0}
					onclick={() => workbench.clearSelection()}
				>
					{t('domain.git.clearSelection')}
				</Button>
			</div>
			<p class="mb-1 font-mono text-micro font-semibold text-muted-foreground">
				{t('domain.git.unstaged')} · {stagePath}
			</p>
			{#if workbench.diff.length === 0}
				<p class="mb-2 font-mono text-micro text-muted-foreground">{t('domain.git.pickFile')}</p>
			{:else}
				{#each workbench.diff as file (file.path)}
					{#if file.path === stagePath}
						{#if file.binary}
							<p class="mb-2 font-mono text-micro text-muted-foreground">
								{t('domain.git.binaryOnlyFile')}
							</p>
						{:else if file.lines.length === 0}
							<p class="mb-2 font-mono text-micro text-muted-foreground">
								{t('domain.git.pickFile')}
							</p>
						{:else}
							{@const hunks = splitHunks(file)}
							{#each hunks as hunk, hunkIndex (hunkIndex)}
								{@const selectable = selectableIndices(hunk.rows)}
								{@const selected = workbench.selectedForHunk(file.path, 'unstaged', hunkIndex)}
								<div class="mb-2 rounded-md border border-border">
									<div class="flex flex-wrap items-center gap-1 border-b border-border px-1.5 py-1">
										<Checkbox
											aria-label={t('domain.git.hunkLabel', { number: hunkIndex + 1 })}
											checked={selectable.length > 0 &&
												selectable.every((v) => selected.includes(v))}
											disabled={gitStore.busy || file.truncated || selectable.length === 0}
											onchange={() =>
												workbench.toggleHunk(file.path, 'unstaged', hunkIndex, selectable)}
										/>
										<span class="font-mono text-micro text-muted-foreground">{hunk.header}</span>
										<span class="ml-auto flex gap-1">
											<IconButton
												icon={copiedHunkKey === `unstaged:${file.path}:${hunkIndex}`
													? 'check'
													: 'copy'}
												label={t('domain.git.copyHunk')}
												disabled={gitStore.busy}
												onclick={() =>
													void copyHunk('unstaged', file, hunkIndex, hunk.header, hunk.rows)}
											/>
											<Button
												size="sm"
												variant="ghost"
												disabled={gitStore.busy}
												data-path={file.path}
												data-hunk={hunkIndex}
												onclick={() => void workbench.stageHunk(file.path, hunkIndex)}
											>
												{t('domain.git.stageHunk', { number: hunkIndex + 1 })}
											</Button>
											<Button
												size="sm"
												variant="ghost"
												disabled={gitStore.busy}
												data-path={file.path}
												data-hunk={hunkIndex}
												onclick={() => void workbench.discardHunk(file.path, hunkIndex)}
											>
												{t('domain.git.discardHunk')}
											</Button>
										</span>
									</div>
									{#if file.truncated}
										<p class="px-2 py-1 font-mono text-micro text-warning">
											{t('domain.git.truncatedNoLines')}
										</p>
									{/if}
									<ul>
										{#each hunk.rows as row, rowIndex (rowIndex)}
											{@const globalIndex = rowIndex}
											{@const isSelectable = row.type === 'add' || row.type === 'del'}
											<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
											<li
												data-stage-row={isSelectable ? '' : undefined}
												data-path={isSelectable ? file.path : undefined}
												data-hunk={isSelectable ? hunkIndex : undefined}
												data-line={isSelectable ? globalIndex : undefined}
												role={isSelectable ? 'button' : undefined}
												aria-pressed={isSelectable
													? workbench.isLineSelected(file.path, 'unstaged', hunkIndex, globalIndex)
													: undefined}
												tabindex={isSelectable ? 0 : undefined}
												onclick={(event) => {
													if (!isSelectable) return;
													const origin = event.target as HTMLElement | null;
													if (origin?.closest?.('input, button')) return;
													workbench.toggleLine(file.path, 'unstaged', hunkIndex, globalIndex);
												}}
												onkeydown={(event) => {
													if (!isSelectable) return;
													if (event.key !== 'Enter' && event.key !== ' ') return;
													event.preventDefault();
													// The row owns Space/Enter; keep the window-level
													// page handler from running a second toggle.
													event.stopPropagation();
													workbench.toggleLine(file.path, 'unstaged', hunkIndex, globalIndex);
												}}
												class="flex items-start gap-1.5 px-1.5 py-0.5 font-mono text-micro leading-5 {row.type ===
												'add'
													? 'bg-success/10 text-success'
													: row.type === 'del'
														? 'bg-destructive/10 text-destructive'
														: 'text-foreground'}"
											>
												{#if isSelectable}
													<Checkbox
														checked={workbench.isLineSelected(
															file.path,
															'unstaged',
															hunkIndex,
															globalIndex,
														)}
														disabled={gitStore.busy || file.truncated}
														onclick={(e) =>
															onLineClick(
																file.path,
																'unstaged',
																hunkIndex,
																globalIndex,
																selectable,
																e,
															)}
														class="mt-0.5"
													/>
												{:else}
													<span class="w-3.5 shrink-0"></span>
												{/if}
												<span class="w-2 shrink-0 opacity-70"
													>{row.type === 'add' ? '+' : row.type === 'del' ? '-' : ' '}</span
												>
												<span class="min-w-0 flex-1 whitespace-pre-wrap break-all"
													>{whitespaceText(row.text)}</span
												>
											</li>
										{/each}
									</ul>
									{#if selected.length > 0}
										<div class="flex gap-1 border-t border-border px-1.5 py-1">
											<Button
												size="sm"
												variant="outline"
												disabled={gitStore.busy}
												onclick={() => void workbench.stageLines(file.path, hunkIndex, selected)}
											>
												{t('domain.git.stageLines')} ({selected.length})
											</Button>
											<Button
												size="sm"
												variant="ghost"
												disabled={gitStore.busy}
												onclick={() => void workbench.discardLines(file.path, hunkIndex, selected)}
											>
												{t('domain.git.discardLines')}
											</Button>
										</div>
									{/if}
								</div>
							{/each}
						{/if}
					{/if}
				{/each}
			{/if}
			<p class="mb-1 font-mono text-micro font-semibold text-muted-foreground">
				{t('domain.git.stagedDiff')} · {stagePath}
			</p>
			{#if workbench.stagedDiff.length === 0}
				<p class="mb-2 font-mono text-micro text-muted-foreground">{t('domain.git.pickFile')}</p>
			{:else}
				{#each workbench.stagedDiff as file (file.path)}
					{#if file.path === stagePath}
						{#if file.binary}
							<p class="mb-2 font-mono text-micro text-muted-foreground">
								{t('domain.git.binaryOnlyFile')}
							</p>
						{:else if file.lines.length === 0}
							<p class="mb-2 font-mono text-micro text-muted-foreground">
								{t('domain.git.pickFile')}
							</p>
						{:else}
							{@const hunks = splitHunks(file)}
							{#each hunks as hunk, hunkIndex (hunkIndex)}
								{@const selectable = selectableIndices(hunk.rows)}
								{@const selected = workbench.selectedForHunk(file.path, 'staged', hunkIndex)}
								<div class="mb-2 rounded-md border border-border">
									<div class="flex flex-wrap items-center gap-1 border-b border-border px-1.5 py-1">
										<Checkbox
											aria-label={t('domain.git.hunkLabel', { number: hunkIndex + 1 })}
											checked={selectable.length > 0 &&
												selectable.every((v) => selected.includes(v))}
											disabled={gitStore.busy || file.truncated || selectable.length === 0}
											onchange={() =>
												workbench.toggleHunk(file.path, 'staged', hunkIndex, selectable)}
										/>
										<span class="font-mono text-micro text-muted-foreground">{hunk.header}</span>
										<span class="ml-auto flex gap-1">
											<IconButton
												icon={copiedHunkKey === `staged:${file.path}:${hunkIndex}`
													? 'check'
													: 'copy'}
												label={t('domain.git.copyHunk')}
												disabled={gitStore.busy}
												onclick={() =>
													void copyHunk('staged', file, hunkIndex, hunk.header, hunk.rows)}
											/>
											<Button
												size="sm"
												variant="ghost"
												disabled={gitStore.busy}
												data-path={file.path}
												data-hunk={hunkIndex}
												onclick={() => void workbench.unstageHunk(file.path, hunkIndex)}
											>
												{t('domain.git.unstageHunk')}
											</Button>
										</span>
									</div>
									{#if file.truncated}
										<p class="px-2 py-1 font-mono text-micro text-warning">
											{t('domain.git.truncatedNoLines')}
										</p>
									{/if}
									<ul>
										{#each hunk.rows as row, rowIndex (rowIndex)}
											{@const globalIndex = rowIndex}
											{@const isSelectable = row.type === 'add' || row.type === 'del'}
											<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
											<li
												data-stage-row={isSelectable ? '' : undefined}
												data-path={isSelectable ? file.path : undefined}
												data-hunk={isSelectable ? hunkIndex : undefined}
												data-line={isSelectable ? globalIndex : undefined}
												role={isSelectable ? 'button' : undefined}
												aria-pressed={isSelectable
													? workbench.isLineSelected(file.path, 'staged', hunkIndex, globalIndex)
													: undefined}
												tabindex={isSelectable ? 0 : undefined}
												onclick={(event) => {
													if (!isSelectable) return;
													const origin = event.target as HTMLElement | null;
													if (origin?.closest?.('input, button')) return;
													workbench.toggleLine(file.path, 'staged', hunkIndex, globalIndex);
												}}
												onkeydown={(event) => {
													if (!isSelectable) return;
													if (event.key !== 'Enter' && event.key !== ' ') return;
													event.preventDefault();
													// The row owns Space/Enter; keep the window-level
													// page handler from running a second toggle.
													event.stopPropagation();
													workbench.toggleLine(file.path, 'staged', hunkIndex, globalIndex);
												}}
												class="flex items-start gap-1.5 px-1.5 py-0.5 font-mono text-micro leading-5 {row.type ===
												'add'
													? 'bg-success/10 text-success'
													: row.type === 'del'
														? 'bg-destructive/10 text-destructive'
														: 'text-foreground'}"
											>
												{#if isSelectable}
													<Checkbox
														checked={workbench.isLineSelected(
															file.path,
															'staged',
															hunkIndex,
															globalIndex,
														)}
														disabled={gitStore.busy || file.truncated}
														onclick={(e) =>
															onLineClick(
																file.path,
																'staged',
																hunkIndex,
																globalIndex,
																selectable,
																e,
															)}
														class="mt-0.5"
													/>
												{:else}
													<span class="w-3.5 shrink-0"></span>
												{/if}
												<span class="w-2 shrink-0 opacity-70"
													>{row.type === 'add' ? '+' : row.type === 'del' ? '-' : ' '}</span
												>
												<span class="min-w-0 flex-1 whitespace-pre-wrap break-all"
													>{whitespaceText(row.text)}</span
												>
											</li>
										{/each}
									</ul>
									{#if selected.length > 0}
										<div class="flex gap-1 border-t border-border px-1.5 py-1">
											<Button
												size="sm"
												variant="outline"
												disabled={gitStore.busy}
												onclick={() => void workbench.unstageLines(file.path, hunkIndex, selected)}
											>
												{t('domain.git.unstageLines')} ({selected.length})
											</Button>
										</div>
									{/if}
								</div>
							{/each}
						{/if}
					{/if}
				{/each}
			{/if}
		{/if}
	{:else if workbench.viewMode === 'blame'}
		{#if !selectedPath}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.noFileSelected')}</p>
		{:else if workbench.blameLoading}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.loading')}</p>
		{:else if workbench.blameLines.length === 0}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.blameEmpty')}</p>
		{:else}
			<p class="mb-1 font-mono text-micro font-semibold text-muted-foreground">
				{selectedPath} · {t('domain.git.viewBlame')}
			</p>
			<ul class="font-mono text-micro leading-5">
				{#each workbench.blameLines as line (line.lineNo)}
					<li class="flex gap-2 px-1 py-px hover:bg-[hsl(var(--state-hover))]">
						<span class="w-10 shrink-0 text-right text-muted-foreground">{line.lineNo}</span>
						<span class="w-16 shrink-0 truncate text-info" title={line.commit}
							>{line.shortCommit}</span
						>
						<span class="w-24 shrink-0 truncate text-muted-foreground" title={line.author}>
							{line.author}
						</span>
						<span class="min-w-0 flex-1 whitespace-pre-wrap break-all">{line.content}</span>
					</li>
				{/each}
			</ul>
		{/if}
	{:else if workbench.viewMode === 'commitFiles'}
		{#if !selectedCommit}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickCommit')}</p>
		{:else}
			<p class="mb-1 font-mono text-micro font-semibold text-muted-foreground">
				{t('domain.git.commitFilesTitle')}
			</p>
			{#if workbench.commitFiles.length === 0}
				<p class="mb-2 font-mono text-micro text-muted-foreground">
					{t('domain.git.pickCommitFile')}
				</p>
			{:else}
				<ul class="mb-2 divide-y divide-border">
					{#each workbench.commitFiles as file (file.path)}
						<li class="flex items-center gap-1">
							<button
								type="button"
								onclick={() =>
									selectedCommit && void workbench.showCommitFileDiff(selectedCommit, file.path)}
								class="flex min-w-0 flex-1 items-center justify-between gap-2 px-1 py-1 text-left hover:bg-[hsl(var(--state-hover))]"
							>
								<span class="truncate font-mono text-micro">{file.path}</span>
								<span class="font-mono text-micro text-muted-foreground">{file.status}</span>
							</button>
							<Button
								size="sm"
								variant="outline"
								disabled={gitStore.busy}
								onclick={() =>
									selectedCommit && void workbench.checkoutCommitFile(selectedCommit, file.path)}
							>
								{t('domain.git.checkoutCommitFile')}
							</Button>
							<Button
								size="sm"
								variant="ghost"
								disabled={gitStore.busy}
								onclick={() =>
									selectedCommit && void workbench.discardCommitFile(selectedCommit, file.path)}
							>
								{t('domain.git.discardCommitFile')}
							</Button>
						</li>
					{/each}
				</ul>
			{/if}
			{#if workbench.diff.length === 0}
				<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickCommitFile')}</p>
			{:else}
				{#each workbench.diff as file (file.path)}
					<div class="mb-2">
						<DiffView
							lines={file.lines}
							binary={file.binary}
							truncated={file.truncated}
							title={file.truncated
								? `${file.path} (+${file.additions}/-${file.deletions}) · truncated`
								: `${file.path} (+${file.additions}/-${file.deletions})`}
						/>
					</div>
				{/each}
			{/if}
		{/if}
	{:else if workbench.panel === 'commits'}
		{#if !selectedCommit}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickCommit')}</p>
		{:else if workbench.diff.length === 0}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickCommitFile')}</p>
		{:else}
			<p class="mb-1 font-mono text-micro text-muted-foreground">{t('domain.git.commitDiffAll')}</p>
			{#each workbench.diff as file (file.path)}
				<div class="mb-2">
					<DiffView
						lines={file.lines}
						binary={file.binary}
						truncated={file.truncated}
						title={file.truncated
							? `${file.path} (+${file.additions}/-${file.deletions}) · truncated`
							: `${file.path} (+${file.additions}/-${file.deletions})`}
					/>
				</div>
			{/each}
		{/if}
	{:else if workbench.panel === 'remoteBranches'}
		{#if !workbench.selection}
			<p class="font-mono text-micro text-muted-foreground">
				{t('domain.git.noRemoteBranchesMatch')}
			</p>
		{:else if workbench.diff.length === 0}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickCommit')}</p>
		{:else}
			<p class="mb-1 font-mono text-micro text-muted-foreground">
				{t('domain.git.remoteBranchDiff', { ref: workbench.selection })}
			</p>
			{#each workbench.diff as file (file.path)}
				<div class="mb-2">
					<DiffView
						lines={file.lines}
						binary={file.binary}
						truncated={file.truncated}
						title={file.truncated
							? `${file.path} (+${file.additions}/-${file.deletions}) · truncated`
							: `${file.path} (+${file.additions}/-${file.deletions})`}
					/>
				</div>
			{/each}
		{/if}
	{:else if workbench.panel === 'conflicts' && workbench.visibleConflicts.length === 0}
		<p class="font-mono text-micro text-muted-foreground">{t('domain.git.conflictEmpty')}</p>
	{:else if workbench.diff.length === 0}
		{@const selectedEntry = selectedPath
			? workbench.files.find((f) => f.path === selectedPath)
			: undefined}
		{@const isUntracked = selectedEntry !== undefined && isUntrackedFile(selectedEntry)}
		{#if isUntracked}
			<p class="font-mono text-micro text-muted-foreground">
				{t('domain.git.untrackedOnlyFile')}
			</p>
		{:else}
			<p class="font-mono text-micro text-muted-foreground">{t('domain.git.pickFile')}</p>
		{/if}
	{:else}
		<p class="mb-1 font-mono text-micro text-muted-foreground">{t('domain.git.unstagedDiff')}</p>
		{#each workbench.diff as file (file.path)}
			<div class="mb-2">
				{#if file.binary}
					<p class="mb-1 font-mono text-micro text-muted-foreground">
						{t('domain.git.binaryOnlyFile')}
					</p>
				{:else}
					{@const count = hunkCount(file)}
					{#if count > 0}
						<div class="mb-1 flex flex-wrap gap-1">
							{#each Array.from({ length: count }, (_, i) => i) as i (i)}
								<Button
									size="sm"
									variant="outline"
									disabled={gitStore.busy}
									data-path={file.path}
									data-hunk={i}
									onclick={() => void workbench.stageHunk(file.path, i)}
								>
									{t('domain.git.stageHunk', { number: i + 1 })}
								</Button>
								<Button
									size="sm"
									variant="ghost"
									disabled={gitStore.busy}
									data-path={file.path}
									data-hunk={i}
									onclick={() => void workbench.discardHunk(file.path, i)}
								>
									{t('domain.git.discardHunk')}
								</Button>
							{/each}
						</div>
					{/if}
				{/if}
				<DiffView
					lines={file.lines}
					binary={file.binary}
					truncated={file.truncated}
					title={file.truncated
						? `${file.path} (+${file.additions}/-${file.deletions}) · truncated`
						: `${file.path} (+${file.additions}/-${file.deletions})`}
				/>
			</div>
		{/each}
	{/if}
</TuiPanel>
