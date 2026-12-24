<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import DiffView from '#lib/ui/components/DiffView.svelte';
	import {
		serializeHunkLines,
		splitSelectionHunks,
		toggleHunkBlock,
		toggleHunkLine,
	} from '#lib/git/selection';
	import MonacoDiffEditor from './MonacoDiffEditor.svelte';
	import { ide, gitChangeAffectsPath } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { getDiff, getDiffRange, getGitFile, getStagedDiff } from '#lib/services/git';
	import { readFsFile, languageForPath } from '#lib/services/fs';
	import type { DiffBase } from '#lib/ide/diff-tabs';
	import { diffEditable } from '#lib/ide/diff-tabs';
	import type { DiffFile } from '#lib/types/diff';
	import { copyPlainText } from '#lib/utils/clipboard';
	import { diffFilesToText } from '#lib/types/diff';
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
	let selectionOpen = $state(false);
	let selectedByHunk = $state<Record<string, number[]>>({});

	const editable = $derived(diffEditable(base));
	const language = $derived(languageForPath(path));
	const busy = $derived(gitActions.busyFor(conn) !== null);

	/** Full-text view needs both sides present, decodable and uncut. */
	const fullText = $derived(
		originalReady && modifiedReady && !originalMissing && !binary && !truncated,
	);

	let loadSeq = 0;

	async function load(): Promise<void> {
		const seq = ++loadSeq;
		loading = true;
		error = null;
		hunks = [];
		originalReady = false;
		modifiedReady = false;
		originalMissing = false;
		binary = false;
		truncated = false;
		selectedByHunk = {};
		try {
			let nextOriginal = '';
			let nextModified = '';
			let nextMissing = false;
			let nextBinary = false;
			let nextTruncated = false;
			let nextHunks: DiffFile[] = [];
			if (base.kind === 'unstaged') {
				await ide.ensureFileTab(path, conn);
				const tab = ide.tabs.find((entry) => entry.conn === conn && entry.path === path);
				if (tab?.isBinary) {
					nextBinary = true;
					nextHunks = await getDiff(path, conn);
				} else {
					const [original, rows] = await Promise.all([
						getGitFile(path, undefined, conn),
						getDiff(path, conn),
					]);
					nextMissing = !original.exists;
					nextOriginal = original.content;
					nextBinary = original.is_binary;
					nextTruncated = original.truncated;
					nextModified =
						tab && !tab.loading
							? tab.content
							: ((await readFsFile(path, { directory: conn || undefined })).content ?? '');
					nextHunks = rows.filter((row) => row.path === path);
				}
			} else if (base.kind === 'staged') {
				const [original, modified, rows] = await Promise.all([
					getGitFile(path, undefined, conn),
					getGitFile(path, ':staged', conn),
					getStagedDiff(path, conn),
				]);
				nextMissing = !original.exists && !modified.exists;
				nextOriginal = original.exists ? original.content : '';
				nextModified = modified.exists ? modified.content : '';
				nextBinary = original.is_binary || modified.is_binary;
				nextTruncated = original.truncated || modified.truncated;
				nextHunks = rows.filter((row) => row.path === path);
			} else {
				const [original, modified, rows] = await Promise.all([
					getGitFile(path, base.parent, conn),
					getGitFile(path, base.commit, conn),
					getDiffRange(base.parent, base.commit, path, conn),
				]);
				nextMissing = !original.exists && !modified.exists;
				nextOriginal = original.exists ? original.content : '';
				nextModified = modified.exists ? modified.content : '';
				nextBinary = original.is_binary || modified.is_binary;
				nextTruncated = original.truncated || modified.truncated;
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
			hunks = nextHunks;
		} catch (e) {
			if (seq !== loadSeq) return;
			error = e instanceof Error ? e.message : String(e);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	let lastLoadedKey = '';
	let lastLoadedVersion = -1;

	$effect(() => {
		const key = `${diffKey}\n${path}\n${conn}\n${base.kind}:${base.kind === 'commit' ? base.commit : ''}`;
		const version = ide.gitVersion(conn);
		const changedPaths = ide.gitChangedPaths(conn);
		if (key === lastLoadedKey) {
			if (version === lastLoadedVersion) return;
			lastLoadedVersion = version;
			// Commit bases are immutable; working-tree shards only reload
			// unstaged/staged tabs whose path the change touched.
			if (base.kind === 'commit') return;
			if (!gitChangeAffectsPath(changedPaths, path)) return;
		} else {
			lastLoadedKey = key;
			lastLoadedVersion = version;
		}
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

	function selectionKey(filePath: string, hunkIndex: number): string {
		return `${filePath}:${hunkIndex}`;
	}

	function selectedFor(filePath: string, hunkIndex: number): number[] {
		return selectedByHunk[selectionKey(filePath, hunkIndex)] ?? [];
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
	}

	function toggleBlock(filePath: string, hunkIndex: number, selectable: number[]): void {
		const key = selectionKey(filePath, hunkIndex);
		const current = selectedByHunk[key] ?? [];
		const next = toggleHunkBlock(current, selectable);
		const updated = { ...selectedByHunk };
		if (next.length > 0) updated[key] = next;
		else delete updated[key];
		selectedByHunk = updated;
	}

	function blockSelected(filePath: string, hunkIndex: number, selectable: number[]): boolean {
		const current = selectedFor(filePath, hunkIndex);
		return selectable.length > 0 && selectable.every((index) => current.includes(index));
	}

	async function stageSelection(): Promise<void> {
		if (busy || !selectableSide || selectedTotal === 0) return;
		const unstage = base.kind === 'staged';
		const entries: Array<{ filePath: string; hunkIndex: number; lines: number[]; all: boolean }> =
			[];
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
			selectedByHunk = {};
			await load();
		} catch (e) {
			toasts.error(
				unstage ? t('page.ide.unstageSelected') : t('page.ide.stageSelected'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div
		class="flex items-center gap-2 border-b border-border px-3 py-1 text-micro text-muted-foreground"
	>
		<span class="min-w-0 flex-1 truncate" title={path}>{path}</span>
		{#if base.kind === 'commit'}
			<span class="shrink-0 font-mono">{base.parent.slice(0, 7)}…{base.commit.slice(0, 7)}</span>
		{:else if base.kind === 'staged'}
			<span class="shrink-0">{t('domain.git.staged')}</span>
		{:else}
			<span class="shrink-0">{t('page.ide.diffTabChangesSuffix')}</span>
		{/if}
		{#if !loading && !error && hunks.length > 0}
			<IconButton icon="copy" label={t('page.ide.copyDiff')} onclick={() => void copyDiffText()} />
		{/if}
		{#if base.kind !== 'commit'}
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
				onChange={(next) => ide.updateContent(path, next, conn)}
				onSave={() => void saveFromDiff()}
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
