<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import DiffView from '#lib/ui/components/DiffView.svelte';
	import {
		serializeHunkLines,
		splitSelectionHunks,
		toggleHunkBlock,
		toggleHunkLine,
		type HunkSelectionBlock,
	} from '#lib/git/selection';
	import { partialEntriesFromSelection, partialSelection } from '#lib/git/partial-selection.svelte';
	import { takeOriginalText } from '#lib/git/diff-revert';
	import MonacoDiffEditor from './MonacoDiffEditor.svelte';
	import DiffImageView from './DiffImageView.svelte';
	import { ide, gitChangeAffectsPath } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import {
		getDiff,
		getDiffRange,
		getGitFile,
		getStagedDiff,
		type GitFileView,
	} from '#lib/services/git';
	import { readFsFile, readFsRaw, languageForPath } from '#lib/services/fs';
	import {
		diffBaseKey,
		diffEditable,
		diffSides,
		type DiffBase,
		type DiffSide,
	} from '#lib/ide/diff-tabs';
	import type { DiffFile } from '#lib/types/diff';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { diffFilesToText } from '#lib/types/diff';
	import { isPreviewableImagePath } from '#lib/utils/image-preview';
	import { t } from '#lib/i18n';

	interface Props {
		diffKey: string;
		/** Editor group id; scopes diff view state so panes stay independent. */
		paneId?: number;
		path: string;
		base: DiffBase;
		/** Owning connection directory; isolates same-named files. */
		conn?: string;
		onOpenInGit?: () => void;
	}

	let { diffKey, paneId = 0, path, base, conn = '', onOpenInGit }: Props = $props();

	let loading = $state(true);
	let error = $state<string | null>(null);
	let hunks = $state<DiffFile[]>([]);
	let originalText = $state('');
	let originalReady = $state(false);
	let originalMissing = $state(false);
	let modifiedText = $state('');
	let modifiedReady = $state(false);
	let binary = $state(false);
	let truncated = $state(false);
	let leftBase64 = $state<string | null>(null);
	let rightBase64 = $state<string | null>(null);
	let leftMissingSide = $state(false);
	let rightMissingSide = $state(false);
	let selectionOpen = $state(false);
	let selectedByHunk = $state<Record<string, number[]>>({});
	let confirmDiscardOpen = $state(false);

	const editable = $derived(diffEditable(base));
	const language = $derived(languageForPath(path));
	const busy = $derived(gitActions.busyFor(conn) !== null);

	/** Full-text view needs both sides present, decodable and uncut. */
	const fullText = $derived(
		originalReady && modifiedReady && !originalMissing && !binary && !truncated,
	);

	const imageDiff = $derived(
		binary &&
			isPreviewableImagePath(path) &&
			(leftBase64 !== null || rightBase64 !== null || leftMissingSide || rightMissingSide),
	);

	const leftLabel = $derived(sideLabel(diffSides(base).left));
	const rightLabel = $derived(sideLabel(diffSides(base).right));

	function sideLabel(side: DiffSide): string {
		if (side.kind === 'worktree') return t('page.ide.diffWorktree');
		if (side.kind === 'staged') return t('domain.git.staged');
		return side.rev === 'HEAD' ? 'HEAD' : side.rev.slice(0, 7);
	}

	let loadSeq = 0;

	async function loadView(
		side: DiffSide,
		targetPath: string,
		scopeConn: string,
	): Promise<GitFileView> {
		if (side.kind === 'staged') return getGitFile(targetPath, ':staged', scopeConn);
		if (side.kind === 'commit') {
			return getGitFile(targetPath, side.rev === 'HEAD' ? undefined : side.rev, scopeConn);
		}
		return {
			path: targetPath,
			rev: 'WORKTREE',
			content: '',
			content_base64: null,
			size: 0,
			truncated: false,
			is_binary: false,
			exists: true,
		};
	}

	function hunksForBase(): Promise<DiffFile[]> {
		if (base.kind === 'unstaged') return getDiff(path, conn);
		if (base.kind === 'staged') return getStagedDiff(path, conn);
		if (base.kind === 'commit') return getDiffRange(base.parent, base.commit, path, conn);
		if (base.kind === 'range') return getDiffRange(base.from, base.to, path, conn);
		return Promise.resolve([]);
	}

	async function load(silent = false): Promise<void> {
		const seq = ++loadSeq;
		if (!silent) {
			loading = true;
			error = null;
			originalReady = false;
			modifiedReady = false;
			originalMissing = false;
			binary = false;
			truncated = false;
			leftBase64 = null;
			rightBase64 = null;
			leftMissingSide = false;
			rightMissingSide = false;
			selectedByHunk = {};
		}
		try {
			const sides = diffSides(base);
			let nextOriginal = '';
			let nextModified = '';
			let nextMissing = false;
			let nextBinary = false;
			let nextTruncated = false;
			let nextLeft = leftBase64;
			let nextRight = rightBase64;
			let nextLeftMissing = false;
			let nextRightMissing = false;
			let nextHunks: DiffFile[] = [];

			if (base.kind === 'unstaged') {
				await ide.ensureFileTab(path, conn);
				if (seq !== loadSeq) return;
				const tab = ide.tabs.find((entry) => entry.conn === conn && entry.path === path);
				const [left, rows] = await Promise.all([loadView(sides.left, path, conn), hunksForBase()]);
				nextMissing = !left.exists;
				nextOriginal = left.content;
				nextLeftMissing = !left.exists;
				nextBinary = left.is_binary || Boolean(tab?.isBinary);
				nextTruncated = left.truncated;
				if (tab && !tab.loading) {
					nextModified = tab.isBinary ? '' : tab.content;
				} else {
					nextModified = (await readFsFile(path, { directory: conn || undefined })).content ?? '';
				}
				if (nextBinary && isPreviewableImagePath(path)) {
					nextLeft = left.content_base64;
					nextRight = await readWorktreeBase64(path, conn);
				} else {
					nextLeft = null;
					nextRight = null;
				}
				nextHunks = rows.filter((row) => row.path === path);
			} else {
				const [left, right, rows] = await Promise.all([
					loadView(sides.left, path, conn),
					loadView(sides.right, path, conn),
					hunksForBase(),
				]);
				nextMissing = !left.exists && !right.exists;
				nextOriginal = left.exists ? left.content : '';
				nextModified = right.exists ? right.content : '';
				nextBinary = left.is_binary || right.is_binary;
				nextTruncated = left.truncated || right.truncated;
				nextLeftMissing = !left.exists;
				nextRightMissing = !right.exists;
				if (nextBinary && isPreviewableImagePath(path)) {
					nextLeft = left.content_base64;
					nextRight = right.content_base64;
				} else {
					nextLeft = null;
					nextRight = null;
				}
				nextHunks = rows.filter((row) => row.path === path);
			}
			if (seq !== loadSeq) return;
			originalMissing = nextMissing;
			originalText = nextOriginal;
			originalReady = true;
			modifiedText = nextModified;
			modifiedReady = true;
			binary = nextBinary;
			truncated = nextTruncated;
			leftBase64 = nextLeft;
			rightBase64 = nextRight;
			leftMissingSide = nextLeftMissing;
			rightMissingSide = nextRightMissing;
			hunks = nextHunks;
			if (base.kind === 'unstaged') restoreSelectionFromStore();
		} catch (e) {
			if (seq !== loadSeq) return;
			// A silent refresh keeps the last rendered content instead of
			// replacing the editor with an error for a transient failure.
			if (!silent || !originalReady) error = e instanceof Error ? e.message : String(e);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	async function readWorktreeBase64(targetPath: string, scopeConn: string): Promise<string | null> {
		try {
			const raw = await readFsRaw(targetPath, ide.scopeOf(scopeConn));
			return raw.content_base64;
		} catch {
			return null;
		}
	}

	let lastLoadedKey = '';
	let lastLoadedVersion = -1;

	$effect(() => {
		const key = `${diffKey}\n${path}\n${conn}\n${diffBaseKey(base)}`;
		const version = ide.gitVersion(conn);
		const changedPaths = ide.gitChangedPaths(conn);
		if (key === lastLoadedKey) {
			if (version === lastLoadedVersion) return;
			lastLoadedVersion = version;
			// Commit bases are immutable; working-tree shards only reload
			// unstaged/staged tabs whose path the change touched.
			if (base.kind === 'commit' || base.kind === 'range') return;
			if (!gitChangeAffectsPath(changedPaths, path)) return;
			void load(true);
			return;
		}
		lastLoadedKey = key;
		lastLoadedVersion = version;
		void load();
	});

	function stageLabel(): string {
		return base.kind === 'staged' ? t('page.ide.unstage') : t('page.ide.stage');
	}

	async function toggleStage(): Promise<void> {
		if (busy || (base.kind !== 'unstaged' && base.kind !== 'staged')) return;
		try {
			await gitActions.runGitAction({
				action: 'stage.toggle',
				params: { path },
				directory: conn || undefined,
			});
		} catch (e) {
			toasts.error(stageLabel(), e instanceof Error ? e.message : undefined);
		}
	}

	async function copyDiffText(): Promise<void> {
		const text = diffFilesToText(hunks.map((file) => ({ title: file.path, file })));
		if (!text) return;
		if (await copyPlainText(text)) {
			toasts.success(t('common.copied'));
		} else {
			toasts.error(t('common.copyFailed'), t('common.copyFailedDetail'));
		}
	}

	async function saveFromDiff(): Promise<void> {
		// Successful saves invalidate the connection shard inside the store.
		await ide.saveFile(path, false, conn);
	}

	const selectableSide = $derived(base.kind === 'unstaged' || base.kind === 'staged');
	const blocksByFile = $derived(hunks.map((file) => ({ file, blocks: splitSelectionHunks(file) })));
	const selectedTotal = $derived(
		Object.values(selectedByHunk).reduce((sum, lines) => sum + lines.length, 0),
	);
	const primaryBlocks = $derived<HunkSelectionBlock[]>(blocksByFile[0]?.blocks ?? []);

	function selectionKey(filePath: string, hunkIndex: number): string {
		return `${filePath}:${hunkIndex}`;
	}

	function selectedFor(filePath: string, hunkIndex: number): number[] {
		return selectedByHunk[selectionKey(filePath, hunkIndex)] ?? [];
	}

	/** Restore the shared partial selection of an unstaged diff after reload. */
	function restoreSelectionFromStore(): void {
		const entries = partialSelection.forPath(conn, path);
		if (entries.length === 0) {
			selectedByHunk = {};
			return;
		}
		const blocks = primaryBlocks;
		const next: Record<string, number[]> = {};
		for (const entry of entries) {
			const block = blocks.find((item) => item.hunkIndex === entry.hunkIndex);
			if (!block) continue;
			const lines =
				entry.lines === null
					? [...block.selectable]
					: entry.lines.filter((index) => block.selectable.includes(index));
			if (lines.length === 0) continue;
			next[selectionKey(path, entry.hunkIndex)] = lines;
		}
		selectedByHunk = next;
	}

	/** Mirror the unstaged selection into the shared commit partial selection. */
	function syncPartialSelection(): void {
		if (base.kind !== 'unstaged') return;
		partialSelection.set(
			conn,
			path,
			partialEntriesFromSelection(path, primaryBlocks, selectedByHunk),
		);
	}

	function clearSelection(): void {
		selectedByHunk = {};
		if (base.kind === 'unstaged') partialSelection.clear(conn, path);
	}

	function toggleLine(
		filePath: string,
		hunkIndex: number,
		lineIndex: number,
		selectable: number[],
	): void {
		const key = selectionKey(filePath, hunkIndex);
		const current = selectedByHunk[key] ?? [];
		const next = toggleHunkLine(current, lineIndex, selectable);
		const updated = { ...selectedByHunk };
		if (next.length > 0) updated[key] = next;
		else delete updated[key];
		selectedByHunk = updated;
		syncPartialSelection();
	}

	function toggleBlock(filePath: string, hunkIndex: number, selectable: number[]): void {
		const key = selectionKey(filePath, hunkIndex);
		const current = selectedByHunk[key] ?? [];
		const next = toggleHunkBlock(current, selectable);
		const updated = { ...selectedByHunk };
		if (next.length > 0) updated[key] = next;
		else delete updated[key];
		selectedByHunk = updated;
		syncPartialSelection();
	}

	function blockSelected(filePath: string, hunkIndex: number, selectable: number[]): boolean {
		const current = selectedFor(filePath, hunkIndex);
		return selectable.length > 0 && selectable.every((index) => current.includes(index));
	}

	interface SelectionEntry {
		filePath: string;
		hunkIndex: number;
		lines: number[];
		all: boolean;
	}

	function collectSelectedEntries(): SelectionEntry[] {
		const entries: SelectionEntry[] = [];
		for (const { file, blocks } of blocksByFile) {
			for (const block of blocks) {
				const selected = selectedFor(file.path, block.hunkIndex);
				if (selected.length === 0) continue;
				const valid = selected.filter((index) => block.selectable.includes(index));
				if (valid.length === 0) continue;
				entries.push({
					filePath: file.path,
					hunkIndex: block.hunkIndex,
					lines: valid,
					all: valid.length === block.selectable.length,
				});
			}
		}
		// Highest hunk first keeps earlier hunk indices stable as patches apply.
		entries.sort((a, b) => b.hunkIndex - a.hunkIndex);
		return entries;
	}

	async function stageSelection(): Promise<void> {
		if (busy || !selectableSide || selectedTotal === 0) return;
		const unstage = base.kind === 'staged';
		const entries = collectSelectedEntries();
		try {
			for (const entry of entries) {
				if (entry.all) {
					await gitActions.runGitAction({
						action: unstage ? 'unstage.hunk' : 'stage.hunk',
						params: { path: entry.filePath, hunkIndex: String(entry.hunkIndex) },
						directory: conn || undefined,
					});
				} else {
					await gitActions.runGitAction({
						action: unstage ? 'unstage.lines' : 'stage.lines',
						params: {
							path: entry.filePath,
							hunkIndex: String(entry.hunkIndex),
							lines: serializeHunkLines(entry.lines),
						},
						directory: conn || undefined,
					});
				}
			}
			clearSelection();
			await load();
		} catch (e) {
			toasts.error(
				unstage ? t('page.ide.unstageSelected') : t('page.ide.stageSelected'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function discardSelection(): Promise<void> {
		confirmDiscardOpen = false;
		if (busy || base.kind !== 'unstaged' || selectedTotal === 0) return;
		const entries = collectSelectedEntries();
		try {
			for (const entry of entries) {
				if (entry.all) {
					await gitActions.runGitAction({
						action: 'discard.hunk',
						params: { path: entry.filePath, hunkIndex: String(entry.hunkIndex) },
						directory: conn || undefined,
					});
				} else {
					await gitActions.runGitAction({
						action: 'discard.lines',
						params: {
							path: entry.filePath,
							hunkIndex: String(entry.hunkIndex),
							lines: serializeHunkLines(entry.lines),
						},
						directory: conn || undefined,
					});
				}
			}
			clearSelection();
			await load();
		} catch (e) {
			toasts.error(t('page.ide.discardSelected'), e instanceof Error ? e.message : undefined);
		}
	}

	function takeOriginalSelection(): void {
		if (busy || base.kind !== 'unstaged' || originalMissing || selectedTotal === 0) return;
		const tab = ide.tabs.find((entry) => entry.conn === conn && entry.path === path);
		const current = tab && !tab.loading ? tab.content : modifiedText;
		const next = takeOriginalText(current, primaryBlocks, selectedByHunk, path);
		if (next === current) return;
		ide.updateContent(path, next, conn);
		ide.pinDiff(diffKey);
		modifiedText = next;
		clearSelection();
		toasts.success(t('page.ide.takeOriginalSelected'));
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div
		class="flex items-center gap-2 border-b border-border px-3 py-1 text-micro text-muted-foreground"
	>
		<span class="min-w-0 flex-1 truncate" title={path}>{path}</span>
		{#if base.kind === 'commit'}
			<span class="shrink-0 font-mono">{base.parent.slice(0, 7)}…{base.commit.slice(0, 7)}</span>
		{:else if base.kind === 'range'}
			<span class="shrink-0 font-mono">{base.from.slice(0, 7)}…{base.to.slice(0, 7)}</span>
		{:else if base.kind === 'staged'}
			<span class="shrink-0">{t('domain.git.staged')}</span>
		{:else}
			<span class="shrink-0">{t('page.ide.diffTabChangesSuffix')}</span>
		{/if}
		{#if !loading && !error && hunks.length > 0}
			<IconButton icon="copy" label={t('page.ide.copyDiff')} onclick={() => void copyDiffText()} />
		{/if}
		{#if base.kind !== 'commit' && base.kind !== 'range'}
			<Button size="sm" variant="ghost" disabled={busy} onclick={() => void toggleStage()}>
				{stageLabel()}
			</Button>
		{/if}
		{#if onOpenInGit}
			<Button size="sm" variant="ghost" onclick={onOpenInGit}>
				{t('page.ide.openInGit')}
			</Button>
		{/if}
	</div>
	{#if !loading && !error && selectableSide && !binary && blocksByFile.some((item) => item.blocks.length > 0)}
		<div class="border-b border-border bg-muted/30">
			<button
				type="button"
				class="flex w-full cursor-pointer items-center gap-1 px-3 py-1 text-left text-micro text-muted-foreground hover:text-foreground"
				aria-expanded={selectionOpen}
				onclick={() => (selectionOpen = !selectionOpen)}
			>
				<Icon name={selectionOpen ? 'chevron-down' : 'chevron-right'} size="xs" />
				<span>{t('page.ide.selectChanges')}</span>
				{#if selectedTotal > 0}
					<span class="text-info">{t('page.ide.selectedLines', { count: selectedTotal })}</span>
				{/if}
			</button>
			{#if selectionOpen}
				<div class="max-h-44 overflow-y-auto border-t border-border px-3 py-1">
					{#each blocksByFile as item, fileIndex (fileIndex)}
						{#each item.blocks as block (block.hunkIndex)}
							{@const key = selectionKey(item.file.path, block.hunkIndex)}
							<div class="mb-1">
								<div class="flex items-center gap-1 py-0.5">
									<Checkbox
										checked={blockSelected(item.file.path, block.hunkIndex, block.selectable)}
										disabled={block.selectable.length === 0}
										label={`${t('page.ide.selectHunk')} ${block.hunkIndex + 1}`}
										hideLabel
										onchange={() => toggleBlock(item.file.path, block.hunkIndex, block.selectable)}
									/>
									<span class="min-w-0 flex-1 truncate font-mono text-micro text-muted-foreground"
										>{block.header}</span
									>
								</div>
								{#each block.rows as row (row.index)}
									<div class="flex items-center gap-1 py-0.5 pl-4">
										<Checkbox
											checked={(selectedByHunk[key] ?? []).includes(row.index)}
											disabled={!row.selectable}
											label={`${t('page.ide.selectLine')} ${row.index + 1}`}
											hideLabel
											onchange={() =>
												toggleLine(item.file.path, block.hunkIndex, row.index, block.selectable)}
										/>
										<span
											class="min-w-0 flex-1 truncate font-mono text-micro {row.line.type === 'add'
												? 'text-success'
												: row.line.type === 'del'
													? 'text-destructive'
													: 'text-muted-foreground'}"
										>
											{row.line.type === 'add' ? '+' : row.line.type === 'del' ? '-' : ' '}{row.line
												.text}
										</span>
									</div>
								{/each}
							</div>
						{/each}
					{/each}
				</div>
				<div class="flex items-center gap-2 border-t border-border px-3 py-1">
					<span class="flex-1"></span>
					{#if base.kind === 'unstaged'}
						<Button
							size="sm"
							variant="ghost"
							disabled={busy || selectedTotal === 0 || originalMissing}
							title={t('page.ide.takeOriginalSelectedHint')}
							onclick={takeOriginalSelection}
						>
							{t('page.ide.takeOriginalSelected')}
						</Button>
						<Button
							size="sm"
							variant="ghost"
							disabled={busy || selectedTotal === 0}
							onclick={() => (confirmDiscardOpen = true)}
						>
							{t('page.ide.discardSelected')}
						</Button>
					{/if}
					<Button
						size="sm"
						variant="outline"
						disabled={busy || selectedTotal === 0}
						onclick={() => void stageSelection()}
					>
						{base.kind === 'staged' ? t('page.ide.unstageSelected') : t('page.ide.stageSelected')}
					</Button>
				</div>
			{/if}
		</div>
	{/if}
	<div class="min-h-0 flex-1">
		{#if loading}
			<p class="p-4 text-caption text-muted-foreground">{t('common.loading')}</p>
		{:else if error}
			<div class="space-y-2 p-4">
				<p class="text-body text-destructive">{error}</p>
				<Button size="sm" variant="outline" onclick={() => void load()}>{t('common.retry')}</Button>
			</div>
		{:else if originalMissing && base.kind === 'unstaged'}
			<div class="space-y-2 p-4">
				<p class="text-body font-medium">{t('page.ide.diffNewFileTitle')}</p>
				<p class="text-caption text-muted-foreground">{t('page.ide.diffNewFileDesc')}</p>
				<Button
					size="sm"
					variant="outline"
					onclick={() => void ide.openFile(path, true, null, null, conn)}
				>
					{t('page.ide.menuOpen')}
				</Button>
			</div>
		{:else if fullText}
			<MonacoDiffEditor
				{diffKey}
				{paneId}
				filePath={editable ? path : null}
				{conn}
				{originalText}
				modifiedText={editable
					? (ide.tabs.find((entry) => entry.conn === conn && entry.path === path)?.content ??
						modifiedText)
					: modifiedText}
				{language}
				{editable}
				onChange={(next) => {
					ide.updateContent(path, next, conn);
					ide.pinDiff(diffKey);
				}}
				onSave={() => void saveFromDiff()}
			/>
		{:else if imageDiff}
			<DiffImageView
				{path}
				{leftBase64}
				{rightBase64}
				{leftLabel}
				{rightLabel}
				leftMissing={leftMissingSide}
				rightMissing={rightMissingSide}
				{truncated}
			/>
		{:else if binary}
			<div class="space-y-2 p-4">
				<p class="text-body font-medium">{t('page.ide.binaryTitle')}</p>
				<p class="text-caption text-muted-foreground">{t('page.ide.binaryDesc')}</p>
			</div>
		{:else if hunks.length === 0}
			<p class="p-4 text-center text-caption text-muted-foreground">{t('page.ide.diffEmpty')}</p>
		{:else}
			<div class="h-full space-y-2 overflow-y-auto p-3">
				{#each hunks as file (file.path)}
					<DiffView
						lines={file.lines}
						binary={file.binary}
						truncated={file.truncated}
						title={file.path}
					/>
				{/each}
			</div>
		{/if}
	</div>
</div>

<Dialog
	open={confirmDiscardOpen}
	title={t('page.ide.discardSelectedTitle')}
	description={t('page.ide.discardSelectedDesc', { path })}
	onclose={() => (confirmDiscardOpen = false)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (confirmDiscardOpen = false)}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="destructive" disabled={busy} onclick={() => void discardSelection()}>
			{t('page.ide.discardSelected')}
		</Button>
	{/snippet}
</Dialog>
