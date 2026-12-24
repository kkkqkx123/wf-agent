<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import DiffView from '#lib/ui/components/DiffView.svelte';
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
