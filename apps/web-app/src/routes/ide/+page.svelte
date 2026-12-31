<script lang="ts">
	import { onMount } from 'svelte';
	import { SvelteMap } from 'svelte/reactivity';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import PageState from '#lib/components/layout/PageState.svelte';
	import PageShell from '#lib/components/layout/PageShell.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Badge from '#lib/ui/components/Badge.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Sheet from '#lib/ui/components/Sheet.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import FileTree from '#lib/components/domain/ide/FileTree.svelte';
	import FileEditor from '#lib/components/domain/ide/FileEditor.svelte';
	import IdeSearchPanel from '#lib/components/domain/ide/IdeSearchPanel.svelte';
	import IdeGitPanel from '#lib/components/domain/ide/IdeGitPanel.svelte';
	import IdeTerminalPanel from '#lib/components/domain/ide/IdeTerminalPanel.svelte';
	import IdeLogPanel from '#lib/components/domain/ide/IdeLogPanel.svelte';
	import IdeRepoManagerDialog from '#lib/components/domain/ide/IdeRepoManagerDialog.svelte';
	import IdeOutlinePanel from '#lib/components/domain/ide/IdeOutlinePanel.svelte';
	import IdeProblemsPanel from '#lib/components/domain/ide/IdeProblemsPanel.svelte';
	import IdeStatusBar from '#lib/components/domain/ide/IdeStatusBar.svelte';
	import IdeQuickOpen from '#lib/components/domain/ide/IdeQuickOpen.svelte';
	import { ide, type IdeConn, connKeyOf, gitChangeAffectsPath } from '#lib/stores/ide.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import { getGitFile } from '#lib/services/git';
	import { onConnectionsChange, onDirectoryChange } from '#lib/api/client';
	import { statFs, readFsRaw, downloadFsBlob } from '#lib/services/fs';
	import { parentOf, pasteClipboard, selectAllLoaded, uploadFiles } from '#lib/ide/clipboard';
	import { computeLineMap, type GutterMark } from '#lib/ide/git-diff-lines';
	import type { DiffTarget } from '#lib/ide/diff-tabs';
	import { parseIdeQuery } from '#lib/utils/ide-url';
	import { preloadIdeEditor } from '#lib/ide/editor-models';
	import { registerIdeShortcuts } from '#lib/ide/ide-shortcuts';
	import { lspSavedForPath } from '#lib/ide/lsp-providers';
	import { t } from '#lib/i18n';
	import { gitPrefs } from '#lib/stores/git-prefs.svelte';
	import { runAutoFetchTick } from '#lib/git/auto-fetch';

	let loading = $state(true);
	/** Background refetch keeps the editor mounted; only the first load swaps in the skeleton. */
	let refreshing = $state(false);
	let loadError = $state<string | null>(null);
	let noRepo = $state(false);
	let pendingClose = $state<{ conn: IdeConn; path: string } | null>(null);
	let ideRoot: HTMLElement | null = $state(null);
	let lastQueryKey = $state<string | null>(null);
	let dropNotice = $state<string | null>(null);
	let editorCursor = $state<{ line: number; col: number } | null>(null);

	let gutterMarks = $state<GutterMark[]>([]);
	let changeLines = $state<number[]>([]);
	let changeIndex = $state(-1);
	let diffOverflow = $state(false);

	async function reload(): Promise<void> {
		// Manual refreshes keep the editor, tree and terminal mounted; the
		// skeleton only shows before the first successful load settles.
		const background = !loading && (ide.root !== '' || ide.tabs.length > 0);
		if (background) {
			refreshing = true;
		} else {
			loading = true;
			loadError = null;
		}
		try {
			const shard = await ide.ensureGitSnapshot();
			if (!shard.meta) {
				const message = shard.error ?? t('page.ide.noRepoTitle');
				const noRepoHint =
					message.includes('no payload') ||
					message.includes('user-git') ||
					message.includes('workspace');
				if (background) {
					toasts.error(t('page.ide.title'), message);
					return;
				}
				if (noRepoHint) {
					noRepo = true;
				} else {
					loadError = message;
				}
				return;
			}
			noRepo = false;
			await ide.loadDir(undefined, '', true);
			const requested = parseIdeQuery(page.url.searchParams);
			if (requested) {
				lastQueryKey = `${requested.conn ?? ''}:${requested.path}:${requested.line ?? ''}:${requested.col ?? ''}`;
				await ide.openFile(
					requested.path,
					false,
					requested.line,
					requested.col,
					requested.conn ?? undefined,
				);
			} else {
				lastQueryKey = null;
				const current = ide.active();
				if (current) await ide.loadFile(current.path, false, current.conn);
			}
		} catch (e) {
			const message = e instanceof Error ? e.message : String(e);
			const noRepoHint =
				message.includes('no payload') ||
				message.includes('user-git') ||
				message.includes('workspace');
			if (background) {
				toasts.error(t('page.ide.title'), message);
				return;
			}
			if (noRepoHint) {
				noRepo = true;
			} else {
				loadError = message;
			}
		} finally {
			loading = false;
			refreshing = false;
		}
	}

	$effect(() => {
		if (!gitPrefs.autoFetch) return;
		const intervalMs = Math.max(1, gitPrefs.autoFetchIntervalMin) * 60_000;
		const timer = window.setInterval(() => {
			void runAutoFetchTick();
		}, intervalMs);
		return () => window.clearInterval(timer);
	});

	onMount(() => {
		void reload();
		// Warm the editor runtime while idle so the first file open never
		// pays the module transform.
		const win = window as Window & {
			requestIdleCallback?: (callback: () => void, options?: { timeout: number }) => number;
		};
		if (typeof win.requestIdleCallback === 'function') {
			win.requestIdleCallback(() => preloadIdeEditor(), { timeout: 3000 });
		} else {
			window.setTimeout(() => preloadIdeEditor(), 1500);
		}
		// Subscribe every open connection for the page lifetime so external
		// git changes invalidate only the matching shard.
		const watchAll = (): void => {
			for (const conn of ide.connectionDirs()) ide.watchGit(conn);
		};
		watchAll();
		const offConnections = onConnectionsChange(() => watchAll());
		const offDirectory = onDirectoryChange(() => watchAll());
		return () => {
			offConnections();
			offDirectory();
		};
	});

	function editingFocused(): boolean {
		const el = document.activeElement as HTMLElement | null;
		if (!el) return false;
		if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') return true;
		if (el.isContentEditable) return true;
		if (typeof el.closest === 'function' && el.closest('.monaco-editor')) return true;
		return false;
	}

	function focusSearch(tab: 'files' | 'content'): void {
		ide.setSidebarOpen(true);
		ide.sidebarView = 'search';
		ide.searchTab = tab;
	}

	function refreshTree(): void {
		const conn = ide.active()?.conn;
		void ide.loadDir(conn, '', true);
		void ide.refreshGit(conn);
	}

	function clipboardTargets(): { paths: string[]; conn: IdeConn | undefined } {
		if (ide.selectedPaths.length > 0)
			return { paths: [...ide.selectedPaths], conn: ide.selectedConn ?? undefined };
		const active = ide.active();
		return { paths: active ? [active.path] : [], conn: active?.conn };
	}

	function pasteDestination(): { dir: string; conn: IdeConn | undefined } {
		const selected = ide.selectedPaths;
		const selectedConn = ide.selectedConn ?? undefined;
		if (selected.length === 1) {
			const only = selected[0] ?? '';
			const state = ide.dirState(selectedConn, only);
			if (state.entries !== null || only === '') return { dir: only, conn: selectedConn };
			return { dir: parentOf(only), conn: selectedConn };
		}
		const active = ide.active();
		return { dir: active ? parentOf(active.path) : '', conn: active?.conn };
	}

	let gutterSeq = 0;
	let gutterTimer: ReturnType<typeof setTimeout> | null = null;
	let lastGutterKey = '';
	let lastGutterVersion = -1;

	interface HeadBaseline {
		version: number;
		exists: boolean;
		content: string;
	}
	const headBaselines = new SvelteMap<string, HeadBaseline>();

	function clearGutter(): void {
		gutterMarks = [];
		changeLines = [];
		changeIndex = -1;
		diffOverflow = false;
	}

	async function headBaseline(conn: string, path: string, version: number): Promise<HeadBaseline> {
		const key = connKeyOf(conn, path);
		const cached = headBaselines.get(key);
		if (cached && cached.version === version) return cached;
		const view = await getGitFile(path, undefined, conn);
		const entry: HeadBaseline = { version, exists: view.exists, content: view.content };
		headBaselines.set(key, entry);
		return entry;
	}

	/** Gutter marks are computed locally from the HEAD baseline and the live
	 * buffer so unsaved edits show immediately without a round trip. */
	async function refreshActiveDiff(): Promise<void> {
		const seq = ++gutterSeq;
		const active = ide.active();
		const path = active?.path;
		if (!active || !path || active.loading || active.isBinary) {
			clearGutter();
			return;
		}
		try {
			const version = ide.gitVersion(active.conn);
			const base = await headBaseline(active.conn, path, version);
			if (seq !== gutterSeq) return;
			const current = ide.active();
			if (!current || current.conn !== active.conn || current.path !== path) return;
			// A file outside HEAD (untracked or new) falls back to the saved
			// disk content so only unsaved edits are marked.
			const baseline = base.exists ? base.content : current.original;
			const map = computeLineMap(baseline, current.content);
			gutterMarks = map.marks;
			changeLines = map.changeLines;
			diffOverflow = map.overflow;
			changeIndex =
				map.changeLines.length > 0
					? Math.min(Math.max(changeIndex, 0), map.changeLines.length - 1)
					: -1;
		} catch {
			if (seq !== gutterSeq) return;
			const current = ide.active();
			if (!current || current.conn !== active.conn || current.path !== path) return;
			clearGutter();
		}
	}

	function scheduleGutter(immediate: boolean): void {
		if (gutterTimer !== null) {
			clearTimeout(gutterTimer);
			gutterTimer = null;
		}
		if (immediate) {
			void refreshActiveDiff();
			return;
		}
		gutterTimer = setTimeout(() => {
			gutterTimer = null;
			void refreshActiveDiff();
		}, 180);
	}

	// Gutter marks reload on file switch, on a shard change touching this
	// path, and (debounced) on buffer edits.
	$effect(() => {
		void ide.activePath;
		const active = ide.active();
		const path = active?.path ?? null;
		const conn = active?.conn ?? '';
		const content = active?.content ?? '';
		const original = active?.original ?? '';
		const loading = active?.loading ?? false;
		const binary = active?.isBinary ?? false;
		const version = path ? ide.gitVersion(conn) : -1;
		const changedPaths = path ? ide.gitChangedPaths(conn) : [];
		if (!path || loading || binary) {
			lastGutterKey = '';
			clearGutter();
			return;
		}
		const key = connKeyOf(conn, path);
		if (key !== lastGutterKey) {
			lastGutterKey = key;
			lastGutterVersion = version;
			changeIndex = -1;
			scheduleGutter(true);
			return;
		}
		if (version !== lastGutterVersion) {
			lastGutterVersion = version;
			if (changedPaths.length > 0 && !gitChangeAffectsPath(changedPaths, path)) return;
			scheduleGutter(true);
			return;
		}
		void content;
		void original;
		scheduleGutter(false);
	});

	// Tabs and diff tabs can reference connections outside the open set;
	// watch those too for the page lifetime.
	$effect(() => {
		for (const tab of ide.tabs) ide.watchGit(tab.conn);
		for (const diff of ide.diffs) ide.watchGit(diff.conn);
	});

	function stepChange(direction: 1 | -1): void {
		const active = ide.active();
		const path = active?.path;
		if (!path || !active || changeLines.length === 0) return;
		const next =
			((((changeIndex < 0 ? 0 : changeIndex) + direction) % changeLines.length) +
				changeLines.length) %
			changeLines.length;
		changeIndex = next;
		const line = changeLines[next];
		if (line !== undefined) void ide.openFile(path, false, line, 1, active.conn);
	}

	function openDiffTab(target: DiffTarget & { conn?: IdeConn }): void {
		ide.openDiff(target, { preview: true });
	}

	async function downloadTargets(targets: {
		paths: string[];
		conn: IdeConn | undefined;
	}): Promise<void> {
		const { paths, conn } = targets;
		if (paths.length === 0) return;
		for (const path of paths) {
			try {
				const raw = await readFsRaw(path, ide.scopeOf(conn));
				downloadFsBlob(raw.filename, raw.mime, raw.content_base64);
			} catch (e) {
				toasts.error(t('page.ide.download'), e instanceof Error ? e.message : undefined);
				return;
			}
		}
	}

	function onEditorDragOver(event: DragEvent): void {
		if (Array.from(event.dataTransfer?.types ?? []).includes('Files')) {
			event.preventDefault();
		}
	}

	async function onEditorDrop(event: DragEvent): Promise<void> {
		const files = event.dataTransfer ? Array.from(event.dataTransfer.files ?? []) : [];
		if (files.length === 0) return;
		event.preventDefault();
		const active = ide.active();
		const dir = active ? parentOf(active.path) : '';
		dropNotice = null;
		const outcome = await uploadFiles(dir, files, {}, active?.conn);
		if (outcome.conflicts.length > 0) {
			dropNotice = t('page.ide.uploadPartial', {
				ok: outcome.uploaded.length,
				failed: outcome.failed.length,
				conflicts: outcome.conflicts.length,
			});
		} else if (outcome.failed.length > 0) {
			dropNotice = t('page.ide.uploadPartial', {
				ok: outcome.uploaded.length,
				failed: outcome.failed.length,
				conflicts: 0,
			});
		}
	}

	$effect(() => {
		const node = ideRoot;
		if (!node) return;
		return registerIdeShortcuts(node, () => ({
			saveFile: () => {
				const current = ide.active();
				if (current && !current.isBinary && !current.saving) {
					void ide.saveFile(current.path, false, current.conn).then((ok) => {
						if (ok) lspSavedForPath(current.conn, current.path);
					});
				}
			},
			saveAll: () => {
				void ide.saveAll();
			},
			closeTab: () => {
				const current = ide.active();
				if (current) requestClose(current.conn, current.path);
			},
			reopenClosed: () => {
				if (!ide.reopenClosed()) toasts.info(t('page.ide.noClosedTab'));
			},
			toggleSidebar: () => ide.setSidebarOpen(!ide.sidebarOpen),
			toggleTerminal: () => {
				ide.setTerminalOpen(!ide.terminalOpen);
			},
			quickOpen: () => (ide.quickOpenOpen = true),
			contentSearch: () => focusSearch('content'),
			revealInTree: () => {
				const current = ide.active();
				if (current) ide.requestReveal(current.path, current.conn);
			},
			copyPath: () => {
				const current = ide.active();
				if (!current) return;
				try {
					void navigator.clipboard.writeText(current.path);
				} catch {
					// Clipboard is best-effort.
				}
			},
			cut: () => {
				if (editingFocused()) return;
				const targets = clipboardTargets();
				if (targets.paths.length === 0) return;
				ide.setClipboard({ mode: 'cut', paths: targets.paths, conn: targets.conn });
			},
			copy: () => {
				if (editingFocused()) return;
				const targets = clipboardTargets();
				if (targets.paths.length === 0) return;
				ide.setClipboard({ mode: 'copy', paths: targets.paths, conn: targets.conn });
			},
			paste: () => {
				if (editingFocused()) return;
				if (!ide.clipboard) return;
				const dest = pasteDestination();
				void pasteClipboard(dest.dir, dest.conn).then(({ ok, failed }) => {
					if (failed.length > 0) {
						toasts.error(
							t('page.ide.paste'),
							t('page.ide.pastePartial', { ok, failed: failed.length }),
						);
					} else if (ok > 0) {
						toasts.success(t('page.ide.pasteDone', { ok }));
					}
				});
			},
			selectAll: () => {
				if (editingFocused()) return;
				selectAllLoaded(ide.selectedConn ?? ide.active()?.conn);
			},
			clearSelection: () => {
				ide.clearSelection();
				if (ide.clipboard?.mode === 'cut') ide.clearClipboard();
			},
			upload: () => {
				const active = ide.active();
				ide.requestUpload(active ? parentOf(active.path) : '', active?.conn);
			},
			download: () => {
				void downloadTargets(clipboardTargets());
			},
			toggleHistory: () => {
				ide.setSidebarOpen(true);
				ide.sidebarView = 'git';
			},
			nextChange: () => stepChange(1),
			prevChange: () => stepChange(-1),
			viewDiff: () => {
				const active = ide.active();
				const path = ide.diffTargetPath() ?? active?.path;
				if (path)
					ide.openDiff({
						path,
						base: { kind: 'unstaged' },
						conn: ide.diffTargetConn() ?? active?.conn,
					});
			},
			splitEditorRight: () => ide.splitPane('x'),
			splitEditorDown: () => ide.splitPane('y'),
			closeEditorGroup: () => ide.closePane(ide.focusedPaneId),
		}));
	});

	$effect(() => {
		if (loading || refreshing || noRepo || loadError) return;
		const requested = parseIdeQuery(page.url.searchParams);
		const key = requested
			? `${requested.path}:${requested.line ?? ''}:${requested.col ?? ''}`
			: null;
		if (key === lastQueryKey) return;
		lastQueryKey = key;
		if (requested) void ide.openFile(requested.path, false, requested.line, requested.col);
	});

	$effect(() => {
		const command = ide.consumeCommand();
		if (!command) return;
		const current = ide.active();
		switch (command) {
			case 'quickOpen':
				ide.quickOpenOpen = true;
				break;
			case 'contentSearch':
			case 'focusSearch':
				focusSearch('content');
				break;
			case 'saveFile':
				if (current && !current.isBinary && !current.saving) {
					void ide.saveFile(current.path, false, current.conn).then((ok) => {
						if (ok) lspSavedForPath(current.conn, current.path);
					});
				}
				break;
			case 'saveAll':
				void ide.saveAll();
				break;
			case 'reveal':
				if (current) ide.requestReveal(current.path, current.conn);
				break;
			case 'copyPath':
				if (!current) break;
				try {
					void navigator.clipboard.writeText(current.path);
				} catch {
					// Clipboard is best-effort.
				}
				break;
			case 'cut': {
				const targets = clipboardTargets();
				if (targets.paths.length > 0)
					ide.setClipboard({ mode: 'cut', paths: targets.paths, conn: targets.conn });
				break;
			}
			case 'copy': {
				const targets = clipboardTargets();
				if (targets.paths.length > 0)
					ide.setClipboard({ mode: 'copy', paths: targets.paths, conn: targets.conn });
				break;
			}
			case 'paste': {
				if (ide.clipboard) {
					const dest = pasteDestination();
					void pasteClipboard(dest.dir, dest.conn);
				}
				break;
			}
			case 'selectAll':
				selectAllLoaded(ide.selectedConn ?? current?.conn);
				break;
			case 'clearSelection':
				ide.clearSelection();
				break;
			case 'upload':
				ide.requestUpload(current ? parentOf(current.path) : '', current?.conn);
				break;
			case 'download':
				void downloadTargets(clipboardTargets());
				break;
			case 'toggleHistory':
				ide.setSidebarOpen(true);
				ide.sidebarView = 'git';
				break;
			case 'nextChange':
				stepChange(1);
				break;
			case 'prevChange':
				stepChange(-1);
				break;
			case 'viewDiff': {
				const path = ide.diffTargetPath() ?? current?.path;
				if (path)
					ide.openDiff({
						path,
						base: { kind: 'unstaged' },
						conn: ide.diffTargetConn() ?? current?.conn,
					});
				break;
			}
			case 'newFile':
				ide.setSidebarOpen(true);
				ide.requestRootCreate(false, current?.conn);
				break;
			case 'newFolder':
				ide.setSidebarOpen(true);
				ide.requestRootCreate(true, current?.conn);
				break;
		}
	});

	$effect(() => {
		if (typeof window === 'undefined') return;
		const onFocus = (): void => {
			const current = ide.active();
			if (!current || current.loading || current.saving) return;
			if (current.content !== current.original || current.isBinary || current.truncated) return;
			if (current.hash === null) {
				void ide.loadFile(current.path, true, current.conn);
				return;
			}
			void statFs(current.path, ide.scopeOf(current.conn))
				.then((stat) => {
					if (stat.hash && stat.hash !== current.hash)
						void ide.loadFile(current.path, true, current.conn);
				})
				.catch(() => {
					// External-change probing is best-effort.
				});
		};
		window.addEventListener('focus', onFocus);
		return () => window.removeEventListener('focus', onFocus);
	});

	$effect(() => {
		if (typeof window === 'undefined') return;
		const onKey = (event: KeyboardEvent): void => {
			if (event.key === 'Escape' && ide.clipboard?.mode === 'cut' && !editingFocused()) {
				ide.clearClipboard();
			}
		};
		window.addEventListener('keydown', onKey);
		return () => window.removeEventListener('keydown', onKey);
	});

	function requestClose(conn: IdeConn, path: string): void {
		if (!ide.isDirty(conn, path)) {
			ide.forceClose(path, conn);
			return;
		}
		pendingClose = { conn, path };
	}

	function confirmClose(save: boolean): void {
		const pending = pendingClose;
		pendingClose = null;
		if (!pending) return;
		if (save) {
			void ide.saveFile(pending.path, false, pending.conn).then((ok) => {
				if (ok) ide.forceClose(pending.path, pending.conn);
			});
		} else {
			ide.forceClose(pending.path, pending.conn);
		}
	}
</script>

{#snippet sidebar()}
	<div class="flex items-center gap-1 border-b border-border px-2">
		<Segmented
			items={[
				{ id: 'tree', label: t('page.ide.sidebarFiles') },
				{ id: 'search', label: t('page.ide.sidebarSearch') },
				{ id: 'git', label: t('page.ide.sidebarGit') },
				{ id: 'outline', label: t('page.ide.sidebarOutline') },
				{ id: 'problems', label: t('page.ide.sidebarProblems') },
			]}
			bind:value={ide.sidebarView}
			size="sm"
			class="flex-1 border-b-0"
		/>
		<IconButton
			icon="refresh"
			label={t('common.refresh')}
			compact
			variant="ghost"
			onclick={() => refreshTree()}
		/>
	</div>
	<div class="min-h-0 flex-1 {ide.sidebarView === 'tree' ? '' : 'hidden'}">
		<FileTree
			onViewDiff={(conn, path) => ide.openDiff({ path, base: { kind: 'unstaged' }, conn })}
		/>
	</div>
	<div class="min-h-0 flex-1 {ide.sidebarView === 'search' ? '' : 'hidden'}">
		<IdeSearchPanel />
	</div>
	<div class="min-h-0 flex-1 {ide.sidebarView === 'git' ? '' : 'hidden'}">
		<IdeGitPanel onViewFileDiff={(target) => openDiffTab(target)} />
	</div>
	<div class="min-h-0 flex-1 {ide.sidebarView === 'outline' ? '' : 'hidden'}">
		<IdeOutlinePanel />
	</div>
	<div class="min-h-0 flex-1 {ide.sidebarView === 'problems' ? '' : 'hidden'}">
		<IdeProblemsPanel />
	</div>
{/snippet}

<PageShell
	contained={false}
	bleed
	mergeHeader
	headerDensity="bar"
	title={t('page.ide.title')}
	{refreshing}
	onrefresh={() => void reload()}
	contentClass="overflow-hidden"
>
	{#snippet meta()}
		<span
			class="flex min-w-0 items-center gap-1.5 text-caption text-muted-foreground lg:hidden xl:flex"
		>
			<Icon name="folder" size="xs" class="shrink-0" />
			<span class="truncate font-mono text-micro" title={ide.rootFor(ide.active()?.conn)}>
				{ide.rootFor(ide.active()?.conn) || t('page.ide.title')}
			</span>
		</span>
		{#if ide.dirtyPaths.length > 0}
			<Badge variant="warning">
				{t('page.ide.unsavedCount', { count: ide.dirtyPaths.length })}
			</Badge>
		{/if}
	{/snippet}
	{#snippet actions()}
		<IconButton
			icon="panel-left"
			label={t('page.ide.sidebarFiles')}
			compact
			active={ide.sidebarOpen}
			aria-pressed={ide.sidebarOpen}
			onclick={() => ide.setSidebarOpen(!ide.sidebarOpen)}
		/>
		<IconButton
			icon="history"
			label={t('page.ide.sidebarGit')}
			compact
			active={ide.sidebarOpen && ide.sidebarView === 'git'}
			aria-pressed={ide.sidebarOpen && ide.sidebarView === 'git'}
			onclick={() => {
				ide.setSidebarOpen(true);
				ide.sidebarView = 'git';
			}}
		/>
		<IconButton
			icon="git-commit"
			label={t('page.ide.showLogPanel')}
			compact
			active={ide.logOpen}
			aria-pressed={ide.logOpen}
			onclick={() => (ide.logOpen ? ide.setLogOpen(false) : ide.openLog())}
		/>
		<IconButton
			icon="terminal"
			label={t('page.ide.showTerminal')}
			compact
			active={ide.terminalOpen}
			aria-pressed={ide.terminalOpen}
			onclick={() => ide.setTerminalOpen(!ide.terminalOpen)}
		/>
		<IconButton
			icon="check"
			label={t('page.ide.saveAll')}
			compact
			disabled={ide.dirtyPaths.length === 0}
			onclick={() => void ide.saveAll()}
		/>
	{/snippet}

	<div class="h-full min-h-0" bind:this={ideRoot}>
		<PageState
			{loading}
			error={loadError}
			empty={noRepo}
			emptyTitle={t('page.ide.noRepoTitle')}
			emptyDescription={t('page.ide.noRepoDesc')}
			onretry={() => void reload()}
		>
			{#snippet emptyActions()}
				<Button size="sm" variant="outline" onclick={() => ide.openRepoManager()}>
					{t('page.ide.repoManager')}
				</Button>
			{/snippet}
			<div class="relative flex h-full min-h-0 flex-col bg-background">
				<div class="flex min-h-0 flex-1 p-2">
					{#if ide.sidebarOpen}
						<aside
							class="flex shrink-0 flex-col overflow-hidden surface-island max-md:hidden"
							style="width: {ide.sidebarWidth}px"
						>
							{@render sidebar()}
						</aside>
						<ResizeHandle
							label={t('layout.sidebar.resize')}
							axis="x"
							class="w-2 shrink-0 text-muted-foreground hover:text-foreground max-md:hidden"
							pillClass="w-1 h-16 bg-border"
							onResize={(delta) => ide.setSidebarWidth(ide.sidebarWidth + delta)}
							onReset={() => ide.resetSidebarWidth()}
						/>
					{/if}
					<section
						class="flex min-w-0 flex-1 flex-col overflow-hidden surface-island"
						role="presentation"
						ondragover={onEditorDragOver}
						ondrop={(e) => void onEditorDrop(e)}
					>
						{#if dropNotice}
							<div
								class="flex items-center gap-2 border-b border-warning/30 bg-warning/10 px-3 py-1 text-micro"
							>
								<span class="min-w-0 flex-1">{dropNotice}</span>
								<button
									type="button"
									class="cursor-pointer underline"
									onclick={() => (dropNotice = null)}
								>
									{t('common.close')}
								</button>
							</div>
						{/if}
						<div class="flex min-h-0 flex-1 {ide.splitAxis === 'x' ? 'flex-row' : 'flex-col'}">
							{#each ide.panes as pane, paneIndex (pane.id)}
								{#if paneIndex > 0}
									<ResizeHandle
										label={t('page.ide.splitView')}
										axis={ide.splitAxis}
										class="{ide.splitAxis === 'x'
											? 'w-2 shrink-0'
											: 'h-2 shrink-0'} text-muted-foreground hover:text-foreground"
										pillClass={ide.splitAxis === 'x' ? 'h-16 w-1 bg-border' : 'w-16 h-1 bg-border'}
										onResize={(delta) => ide.resizePane(pane.id, -delta)}
										onReset={() => ide.resetPaneSizes()}
									/>
								{/if}
								<div
									class="flex min-h-0 min-w-0 flex-col"
									style="flex: {pane.size} 1 0%"
									onfocusin={() => ide.focusPane(pane.id)}
								>
									<FileEditor
										paneId={pane.id}
										onRequestClose={requestClose}
										gutterMarks={pane.id === ide.focusedPaneId ? gutterMarks : []}
										diffOverflow={pane.id === ide.focusedPaneId ? diffOverflow : false}
										onCursorChange={(next) => (editorCursor = next)}
										onOpenFullDiff={() => {
											const active = ide.active();
											const path = ide.diffTargetPath() ?? active?.path;
											if (path)
												ide.openDiff({
													path,
													base: { kind: 'unstaged' },
													conn: ide.diffTargetConn() ?? active?.conn,
												});
										}}
										onOpenInGit={() => void goto(resolve('/git'))}
									/>
								</div>
							{/each}
						</div>
					</section>
				</div>
				<div
					class="mx-1.5 mb-1.5 shrink-0 overflow-hidden surface-island {ide.logOpen
						? ''
						: 'hidden'} max-md:fixed max-md:inset-0 max-md:z-workbench max-md:m-0 max-md:rounded-none"
				>
					<IdeLogPanel />
				</div>
				<!-- Keep the terminal mounted while hidden so open sessions and sockets survive toggling. -->
				<div
					class="mx-1.5 mb-1.5 shrink-0 overflow-hidden surface-island {ide.terminalOpen
						? ''
						: 'hidden'}"
				>
					<IdeTerminalPanel
						repo={ide.rootFor(ide.active()?.conn)}
						directory={ide.directoryOf(ide.active()?.conn)}
					/>
				</div>
				<IdeStatusBar cursor={editorCursor} />
			</div>
		</PageState>
	</div>
</PageShell>

<IdeRepoManagerDialog />

{#if ide.sidebarOpen}
	<div class="md:hidden">
		<Sheet
			open={ide.sidebarOpen}
			side="left"
			width="min(18rem, 85vw)"
			class="bg-card border-l-0 shadow-island"
			onclose={() => ide.setSidebarOpen(false)}
		>
			<!-- Cancel the sheet's body padding so the sidebar keeps its
				edge-to-edge workbench layout. -->
			<div class="-mx-4 -my-3 flex h-[calc(100%+1.5rem)] min-h-0 flex-col overflow-hidden">
				{@render sidebar()}
			</div>
		</Sheet>
	</div>
{/if}

<Dialog
	open={pendingClose !== null}
	title={t('page.ide.unsavedTitle')}
	description={t('page.ide.unsavedDesc')}
>
	<div class="flex justify-end gap-2 p-4">
		<Button size="sm" variant="ghost" onclick={() => (pendingClose = null)}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="outline" onclick={() => confirmClose(false)}>
			{t('page.ide.discard')}
		</Button>
		<Button size="sm" variant="default" onclick={() => confirmClose(true)}>
			{t('page.ide.saveAndClose')}
		</Button>
	</div>
</Dialog>

<IdeQuickOpen bind:open={ide.quickOpenOpen} />
