<script lang="ts">
	import { onMount } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import ContextMenu, { type ContextMenuItem } from '#lib/ui/components/ContextMenu.svelte';
	import { connKeyOf, ide, type IdeConn } from '#lib/stores/ide.svelte';
	import { ptyStoreFor } from '#lib/stores/pty-session.svelte';
	import { createFsEntry, downloadFsBlob, readFsRaw, renameFsEntry } from '#lib/services/fs';
	import { deletePaths, parentOf, pasteClipboard, uploadFiles } from '#lib/ide/clipboard';
	import { t } from '#lib/i18n';
	import { buildIdeUrl } from '#lib/utils/ide-url';
	import { invalidateFsTreeIndex } from '#lib/utils/fs-tree-index';
	import { IDE_TREE_ROW_HEIGHT_PX } from '#lib/utils/file-tree-window';
	import type { GitBadgeLevel } from '#lib/utils/git-badges';
	import type { FileDecoration } from '#lib/ide/file-decorations';
	import { iconForEntry, iconForFile } from '#lib/ide/file-icons';
	import {
		onConnectionsChange,
		onDirectoryChange,
		readBackgroundConnections,
		resolveDirectory,
		shortWorkspaceName,
	} from '#lib/api/client';

	interface Props {
		onViewDiff?: (conn: IdeConn | undefined, path: string) => void;
	}

	let { onViewDiff }: Props = $props();

	/** Open connection directories: main first, then backgrounds. */
	let sections = $state<IdeConn[]>([]);

	function refreshSections(): void {
		let main = '';
		try {
			main = resolveDirectory() ?? '';
		} catch {
			main = '';
		}
		const rest = readBackgroundConnections().filter((dir) => dir !== main);
		sections = [main, ...rest];
	}

	function sectionLabel(conn: IdeConn): string {
		return shortWorkspaceName(conn) || conn || 'local';
	}

	/** Compound tree key for one entry of one connection. */
	function keyOf(conn: IdeConn, path: string): string {
		return connKeyOf(conn, path);
	}

	let filter = $state('');
	let expanded = new SvelteSet<string>([]);
	let creating = $state<{ conn: IdeConn; parent: string; isDir: boolean } | null>(null);
	let newName = $state('');
	let renaming = $state<{ conn: IdeConn; path: string } | null>(null);
	let renameValue = $state('');
	let actionError = $state<string | null>(null);
	let deleteOpen = $state(false);
	let pendingDelete = $state<{ conn: IdeConn; paths: string[] } | null>(null);
	let pendingDeleteIsDir = $state(false);
	let menu = $state<{
		conn: IdeConn;
		x: number;
		y: number;
		target: string;
		isDir: boolean;
	} | null>(null);
	let dropTarget = $state<string | null>(null);
	let dragState = $state<{ conn: IdeConn; paths: string[] } | null>(null);
	let uploadTarget = $state<{ conn: IdeConn; dir: string }>({ conn: '', dir: '' });
	let pendingOverwrite = $state<{
		conn: IdeConn;
		destDir: string;
		files: File[];
		names: string[];
		conflicts: string[];
	} | null>(null);
	let fileInput: HTMLInputElement | null = $state(null);
	let createInput: HTMLInputElement | null = $state(null);
	let renameInput: HTMLInputElement | null = $state(null);

	function cancelInlineEdit(): void {
		creating = null;
		renaming = null;
	}

	$effect(() => {
		if (creating && createInput) {
			createInput.focus();
			createInput.select();
		}
	});

	$effect(() => {
		if (renaming && renameInput) {
			renameInput.focus();
			renameInput.select();
		}
	});

	const MAX_DIR_ENTRIES = 200;
	const treeRowHeightStyle = `--ide-tree-row-height: ${IDE_TREE_ROW_HEIGHT_PX}px`;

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

	function decorationTooltip(decoration: FileDecoration, dirty: boolean): string {
		const parts: string[] = [];
		if (decoration.git) parts.push(gitLabel(decoration.git));
		if (decoration.errors > 0)
			parts.push(t('page.ide.problemErrors', { count: decoration.errors }));
		else if (decoration.warnings > 0)
			parts.push(t('page.ide.problemWarnings', { count: decoration.warnings }));
		if (dirty) parts.push(t('page.ide.unsaved'));
		return parts.join(' \u00B7 ');
	}

	onMount(() => {
		refreshSections();
		for (const conn of sections) {
			expanded.add(keyOf(conn, ''));
			void ide.loadDir(conn, '');
			void ide.ensureGitSnapshot(conn);
			void ide.ensureGitExtras(conn);
		}
		const offConnections = onConnectionsChange(() => {
			refreshSections();
			for (const conn of sections) {
				if (!expanded.has(keyOf(conn, ''))) expanded.add(keyOf(conn, ''));
				void ide.loadDir(conn, '');
				void ide.ensureGitSnapshot(conn);
				void ide.ensureGitExtras(conn);
			}
		});
		const offDirectory = onDirectoryChange(() => {
			refreshSections();
			void ide.loadDir(undefined, '', true);
			void ide.ensureGitSnapshot();
			void ide.ensureGitExtras();
		});
		return () => {
			offConnections();
			offDirectory();
		};
	});

	$effect(() => {
		const target = ide.revealRequest;
		if (!target) return;
		const conn = target.conn ?? ide.mainDir();
		const parts = target.path.split('/').filter(Boolean);
		let prefix = '';
		for (let i = 0; i < parts.length - 1; i += 1) {
			prefix = prefix ? `${prefix}/${parts[i]}` : parts[i];
			if (!expanded.has(keyOf(conn, prefix))) {
				expanded.add(keyOf(conn, prefix));
				void ide.loadDir(conn, prefix);
			}
		}
		ide.setSelection([target.path], conn);
		ide.anchorPath = target.path;
		ide.consumeReveal();
	});

	$effect(() => {
		// Pull listings for every open directory from an effect instead of
		// the render path: fetching during render would write reactive state
		// while the template is being evaluated. A published listing
		// re-triggers this effect, which then sees the loaded flag and stops.
		for (const conn of sections) {
			const open: string[] = [keyOf(conn, '')];
			for (const key of expanded) {
				if (key.startsWith(`${conn}\n`) && !open.includes(key)) open.push(key);
			}
			for (const key of open) {
				const path = key === conn ? '' : key.slice(conn.length + 1);
				const state = ide.dirState(conn, path);
				if (!state.loaded && !state.loading) void ide.loadDir(conn, path);
			}
		}
	});

	let handledCreateNonce = 0;
	$effect(() => {
		const request = ide.rootCreateRequest;
		if (!request || request.nonce === handledCreateNonce) return;
		handledCreateNonce = request.nonce;
		const conn = request.conn ?? ide.mainDir();
		if (!expanded.has(keyOf(conn, ''))) expanded.add(keyOf(conn, ''));
		startCreate(conn, '', request.isDir);
	});

	let handledUploadNonce = 0;
	$effect(() => {
		const request = ide.uploadRequest;
		if (!request || request.nonce === handledUploadNonce) return;
		handledUploadNonce = request.nonce;
		openUploadPicker(request.conn ?? ide.mainDir(), request.dir);
	});

	function toggle(conn: IdeConn, path: string): void {
		const key = keyOf(conn, path);
		if (expanded.has(key)) expanded.delete(key);
		else {
			expanded.add(key);
			void ide.loadDir(conn, path);
		}
	}

	function visibleEntries(
		conn: IdeConn,
		path: string,
	): { shown: typeof entries; overflow: number } {
		const state = ide.dirState(conn, path);
		const entries = state.entries ?? [];
		const needle = filter.trim().toLowerCase();
		const matched = needle ? entries.filter((e) => e.path.toLowerCase().includes(needle)) : entries;
		if (matched.length <= MAX_DIR_ENTRIES) return { shown: matched, overflow: 0 };
		return { shown: matched.slice(0, MAX_DIR_ENTRIES), overflow: matched.length - MAX_DIR_ENTRIES };
	}

	function flattenVisible(conn: IdeConn): string[] {
		const out: string[] = [];
		const walk = (dir: string): void => {
			for (const entry of visibleEntries(conn, dir).shown) {
				out.push(entry.path);
				if (entry.is_dir && expanded.has(keyOf(conn, entry.path))) walk(entry.path);
			}
		};
		walk('');
		return out;
	}

	function rowDecoration(conn: IdeConn, path: string, isDir: boolean): FileDecoration | null {
		return isDir ? ide.dirDecoration(conn, path) : ide.fileDecoration(conn, path);
	}

	function isIgnoredPath(conn: IdeConn, path: string): boolean {
		const ignored = ide.gitShard(conn).ignored;
		if (ignored.length === 0) return false;
		return ignored.some((raw) => {
			const entry = raw.replace(/\/+$/, '');
			return entry !== '' && (path === entry || path.startsWith(`${entry}/`));
		});
	}

	function isNestedRepo(conn: IdeConn, path: string): boolean {
		const roots = ide.gitShard(conn).nestedRoots;
		if (roots.length === 0) return false;
		return roots.some((raw) => raw.replace(/\/+$/, '') === path);
	}

	function isCut(conn: IdeConn, path: string): boolean {
		return (
			ide.clipboard?.mode === 'cut' &&
			(ide.clipboard.conn ?? ide.mainDir()) === conn &&
			(ide.clipboard.paths.includes(path) ?? false)
		);
	}

	function effectiveTargets(conn: IdeConn, target: string): string[] {
		if (
			ide.selectedConn === conn &&
			ide.selectedPaths.includes(target) &&
			ide.selectedPaths.length > 0
		) {
			return [...ide.selectedPaths];
		}
		return target ? [target] : [];
	}

	function rangeSelect(conn: IdeConn, anchor: string, to: string): void {
		const flat = flattenVisible(conn);
		const a = flat.indexOf(anchor);
		const b = flat.indexOf(to);
		if (a < 0 || b < 0) {
			const merged = ide.selectedConn === conn ? [...ide.selectedPaths] : [];
			for (const p of [anchor, to]) if (!merged.includes(p)) merged.push(p);
			ide.setSelection(merged, conn);
			ide.anchorPath = to;
			return;
		}
		const [lo, hi] = a <= b ? [a, b] : [b, a];
		ide.setSelection(flat.slice(lo, hi + 1), conn);
		ide.anchorPath = to;
	}

	async function openEntry(
		conn: IdeConn,
		path: string,
		isDir: boolean,
		preview = true,
	): Promise<void> {
		if (isDir) {
			toggle(conn, path);
			return;
		}
		actionError = null;
		try {
			await ide.openFile(path, preview, null, null, conn);
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
		}
	}

	function handleRowClick(conn: IdeConn, event: MouseEvent, path: string, isDir: boolean): void {
		if (event.ctrlKey || event.metaKey) {
			const current = ide.selectedConn === conn ? ide.selectedPaths : [];
			const next = new SvelteSet(current);
			if (next.has(path)) next.delete(path);
			else next.add(path);
			ide.setSelection([...next], conn);
			ide.anchorPath = path;
			return;
		}
		if (event.shiftKey) {
			rangeSelect(conn, ide.anchorPath ?? path, path);
			return;
		}
		ide.setSelection([path], conn);
		ide.anchorPath = path;
		void openEntry(conn, path, isDir, true);
	}

	function startCreate(conn: IdeConn, parent: string, isDir: boolean): void {
		renaming = null;
		creating = { conn, parent, isDir };
		newName = '';
		actionError = null;
	}

	async function commitCreate(): Promise<void> {
		const draft = creating;
		if (!draft || !newName.trim()) {
			creating = null;
			return;
		}
		const target = draft.parent ? `${draft.parent}/${newName.trim()}` : newName.trim();
		creating = null;
		try {
			const scope = ide.scopeOf(draft.conn);
			await createFsEntry(target, draft.isDir, scope);
			ide.invalidateDir(draft.conn, draft.parent);
			invalidateFsTreeIndex();
			await ide.loadDir(draft.conn, draft.parent, true);
			ide.invalidateGit(draft.conn, [target]);
			if (!draft.isDir) await ide.openFile(target, false, null, null, draft.conn);
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
		}
	}

	function startRename(conn: IdeConn, path: string): void {
		creating = null;
		renaming = { conn, path };
		renameValue = path.split('/').pop() ?? path;
		actionError = null;
	}

	async function commitRename(conn: IdeConn, path: string): Promise<void> {
		if (!renaming || renaming.conn !== conn || renaming.path !== path) return;
		renaming = null;
		const base = parentOf(path);
		const raw = renameValue.trim().replace(/^\.\/+/, '');
		if (!raw) return;
		const target = base ? `${base}/${raw}` : raw;
		if (target === path) return;
		try {
			const scope = ide.scopeOf(conn);
			await renameFsEntry(path, target, scope);
			ide.invalidateDir(conn, base);
			const targetBase = parentOf(target);
			if (targetBase !== base) ide.invalidateDir(conn, targetBase);
			invalidateFsTreeIndex();
			// Unconditional: the invalidate above already cleared `loaded`, so a
			// guarded reload would never run and the tree would keep the old name.
			await ide.loadDir(conn, base, true);
			if (targetBase !== base) await ide.loadDir(conn, targetBase, true);
			ide.invalidateGit(conn, [path, target]);
			ide.retargetPath(path, target, conn);
			ide.setSelection([target], conn);
			ide.anchorPath = target;
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
		}
	}

	function requestRemove(conn: IdeConn, paths: string[], isDir: boolean): void {
		pendingDelete = { conn, paths: [...paths] };
		pendingDeleteIsDir = isDir && paths.length === 1;
		deleteOpen = true;
		actionError = null;
	}

	function deleteDescription(): string {
		const pending = pendingDelete;
		if (!pending || pending.paths.length === 0) return '';
		if (pending.paths.length > 1) {
			return t('page.ide.confirmDeleteMany', { count: pending.paths.length });
		}
		const target = pending.paths[0];
		if (!target) return '';
		if (pendingDeleteIsDir) {
			const count = ide.dirState(pending.conn, target).entries?.length;
			if (typeof count === 'number') {
				return t('page.ide.confirmDeleteDir', { path: target, count });
			}
		}
		return t('page.ide.confirmDelete', { path: target });
	}

	function cancelRemove(): void {
		pendingDelete = null;
		deleteOpen = false;
	}

	async function confirmRemove(): Promise<void> {
		const pending = pendingDelete;
		pendingDelete = null;
		deleteOpen = false;
		if (!pending || pending.paths.length === 0) return;
		const { ok, failed } = await deletePaths(pending.paths, pending.conn);
		if (failed.length > 0) {
			actionError = t('page.ide.deletePartial', { ok, failed: failed.length });
		} else {
			actionError = null;
		}
	}

	function openMenu(conn: IdeConn, event: MouseEvent, target: string, isDir: boolean): void {
		event.preventDefault();
		event.stopPropagation();
		menu = { conn, x: event.clientX, y: event.clientY, target, isDir };
	}

	function openMenuKeyboard(
		conn: IdeConn,
		event: KeyboardEvent,
		target: string,
		isDir: boolean,
	): void {
		if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
			event.preventDefault();
			const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
			menu = { conn, x: rect.left + 24, y: rect.top + rect.height, target, isDir };
		}
	}

	function menuItems(): ContextMenuItem[] {
		if (!menu) return [];
		const hasClipboard = (ide.clipboard?.paths.length ?? 0) > 0;
		if (!menu.target) {
			const items: ContextMenuItem[] = [
				{ id: 'new-file', label: t('page.ide.newFile') },
				{ id: 'new-folder', label: t('page.ide.newFolder') },
				{ id: 'upload', label: t('page.ide.uploadFiles') },
			];
			if (hasClipboard) items.push({ id: 'paste', label: t('page.ide.paste') });
			items.push({ id: 'refresh', label: t('common.refresh') });
			return items;
		}
		const targets = effectiveTargets(menu.conn, menu.target);
		const multi = targets.length > 1;
		const items: ContextMenuItem[] = [];
		if (!multi && !menu.isDir) {
			items.push({ id: 'open', label: t('page.ide.menuOpen') });
			items.push({ id: 'open-pinned', label: t('page.ide.menuOpenPinned') });
			items.push({ id: 'open-new-window', label: t('page.ide.openInNewWindow') });
		}
		if (!multi && menu.isDir) {
			items.push({ id: 'new-file', label: t('page.ide.newFile') });
			items.push({ id: 'new-folder', label: t('page.ide.newFolder') });
		}
		items.push({ id: 'cut', label: t('page.ide.cut') });
		items.push({ id: 'copy', label: t('page.ide.copy') });
		if (!multi && menu.isDir && hasClipboard) {
			items.push({ id: 'paste', label: t('page.ide.paste') });
		}
		if (!multi && !menu.isDir) {
			items.push({ id: 'download', label: t('page.ide.download') });
			items.push({ id: 'view-diff', label: t('page.ide.viewDiff') });
			items.push({ id: 'file-history', label: t('page.ide.fileHistory') });
		}
		if (multi) {
			items.push({ id: 'download', label: t('page.ide.download') });
		}
		if (!multi && menu.isDir) {
			items.push({ id: 'upload', label: t('page.ide.uploadFiles') });
			items.push({ id: 'open-terminal', label: t('page.ide.menuOpenTerminal') });
		}
		items.push({ id: 'copy-path', label: t('page.ide.copyPath') });
		items.push({ id: 'copy-relative-path', label: t('page.ide.copyRelativePath') });
		if (!multi && !menu.isDir) {
			items.push({ id: 'terminal-file', label: t('page.ide.menuOpenTerminal') });
		}
		if (!multi) items.push({ id: 'rename', label: t('page.ide.rename') });
		items.push({
			id: 'delete',
			label: multi ? `${t('page.ide.delete')} (${targets.length})` : t('page.ide.delete'),
			danger: true,
		});
		return items;
	}

	function menuTitle(): string {
		if (!menu || !menu.target) return t('page.ide.fileTree');
		const targets = effectiveTargets(menu.conn, menu.target);
		if (targets.length > 1) return t('page.ide.selectedCount', { count: targets.length });
		return menu.target.split('/').pop() ?? menu.target;
	}

	async function copyText(value: string): Promise<void> {
		try {
			await navigator.clipboard.writeText(value);
		} catch {
			actionError = t('page.ide.copyFailed');
		}
	}

	async function openInTerminal(conn: IdeConn, target: string, isDir: boolean): Promise<void> {
		const dir = isDir ? target : parentOf(target);
		const root = ide.rootFor(conn);
		const cwd = root ? (dir ? `${root}/${dir}` : root) : undefined;
		try {
			if (!root) {
				actionError = t('page.ide.terminalFailed');
				return;
			}
			const store = ptyStoreFor(root);
			ide.setTerminalOpen(true);
			await store.spawn({ cwd, directory: conn || undefined });
		} catch {
			actionError = t('page.ide.terminalFailed');
		}
	}

	async function doPaste(conn: IdeConn, destDir: string): Promise<void> {
		actionError = null;
		const { ok, failed } = await pasteClipboard(destDir, conn);
		if (failed.length > 0) {
			actionError = t('page.ide.pastePartial', { ok, failed: failed.length });
		}
	}

	async function downloadPaths(conn: IdeConn, paths: string[]): Promise<void> {
		actionError = null;
		const scope = ide.scopeOf(conn);
		let started = 0;
		for (const path of paths) {
			try {
				const raw = await readFsRaw(path, scope);
				downloadFsBlob(raw.filename, raw.mime, raw.content_base64);
				started += 1;
			} catch (e) {
				actionError = e instanceof Error ? e.message : String(e);
				return;
			}
		}
		if (started > 0 && paths.length === 1) {
			actionError = null;
		}
	}

	function openUploadPicker(conn: IdeConn, dir: string): void {
		uploadTarget = { conn, dir };
		pendingOverwrite = null;
		fileInput?.click();
	}

	async function doUploadFiles(
		conn: IdeConn,
		destDir: string,
		files: File[],
		names?: string[],
		overwrite = false,
	): Promise<void> {
		actionError = null;
		const outcome = await uploadFiles(destDir, files, { overwrite, names }, conn);
		if (!overwrite && outcome.conflicts.length > 0) {
			pendingOverwrite = {
				conn,
				destDir,
				files,
				names: names ?? files.map((f) => f.name),
				conflicts: outcome.conflicts,
			};
			if (outcome.uploaded.length > 0 || outcome.failed.length > 0) {
				actionError = t('page.ide.uploadPartial', {
					ok: outcome.uploaded.length,
					failed: outcome.failed.length,
					conflicts: outcome.conflicts.length,
				});
			}
			return;
		}
		if (outcome.failed.length > 0 || outcome.conflicts.length > 0) {
			actionError = t('page.ide.uploadPartial', {
				ok: outcome.uploaded.length,
				failed: outcome.failed.length,
				conflicts: outcome.conflicts.length,
			});
		}
	}

	function onPickerChange(): void {
		const files = fileInput ? Array.from(fileInput.files ?? []) : [];
		if (fileInput) fileInput.value = '';
		if (files.length === 0) return;
		void doUploadFiles(uploadTarget.conn, uploadTarget.dir, files);
	}

	async function confirmOverwriteAll(): Promise<void> {
		const pending = pendingOverwrite;
		pendingOverwrite = null;
		if (!pending) return;
		await doUploadFiles(pending.conn, pending.destDir, pending.files, pending.names, true);
	}

	function handleMenuAction(id: string): void {
		const current = menu;
		menu = null;
		if (!current) return;
		const conn = current.conn;
		const target = current.target;
		if (!target) {
			if (id === 'new-file') startCreate(conn, '', false);
			else if (id === 'new-folder') startCreate(conn, '', true);
			else if (id === 'upload') openUploadPicker(conn, '');
			else if (id === 'paste') void doPaste(conn, '');
			else if (id === 'refresh') {
				void ide.loadDir(conn, '', true);
				void ide.refreshGit(conn);
			}
			return;
		}
		const targets = effectiveTargets(conn, target);
		if (id === 'open') void openEntry(conn, target, current.isDir, true);
		else if (id === 'open-pinned') void openEntry(conn, target, current.isDir, false);
		else if (id === 'open-new-window') {
			window.open(buildIdeUrl(target, null, null, conn || null), '_blank', 'noopener');
		} else if (id === 'cut') {
			ide.setClipboard({ mode: 'cut', paths: targets, conn });
		} else if (id === 'copy') {
			ide.setClipboard({ mode: 'copy', paths: targets, conn });
		} else if (id === 'paste') {
			const dest = current.isDir ? target : parentOf(target);
			void doPaste(conn, dest);
		} else if (id === 'download') void downloadPaths(conn, targets);
		else if (id === 'view-diff') onViewDiff?.(conn, target);
		else if (id === 'file-history') ide.openFileHistory(target, conn);
		else if (id === 'upload') openUploadPicker(conn, current.isDir ? target : parentOf(target));
		else if (id === 'copy-path') void copyText(target);
		else if (id === 'copy-relative-path') void copyText(target);
		else if (id === 'new-file') {
			if (!expanded.has(keyOf(conn, target))) {
				expanded.add(keyOf(conn, target));
				void ide.loadDir(conn, target);
			}
			startCreate(conn, target, false);
		} else if (id === 'new-folder') {
			if (!expanded.has(keyOf(conn, target))) {
				expanded.add(keyOf(conn, target));
				void ide.loadDir(conn, target);
			}
			startCreate(conn, target, true);
		} else if (id === 'open-terminal' || id === 'terminal-file')
			void openInTerminal(conn, target, current.isDir);
		else if (id === 'rename') startRename(conn, target);
		else if (id === 'delete') requestRemove(conn, targets, current.isDir);
	}

	function onRowDragStart(conn: IdeConn, path: string, event: DragEvent): void {
		const selected = ide.selectedConn === conn ? ide.selectedPaths : [];
		const moving = selected.includes(path) && selected.length > 0 ? [...selected] : [path];
		dragState = { conn, paths: moving };
		if (event.dataTransfer) {
			event.dataTransfer.effectAllowed = 'move';
			try {
				event.dataTransfer.setData('text/plain', moving.join('\n'));
			} catch {
				// Drag payload is best-effort.
			}
		}
	}

	function onRowDragOver(conn: IdeConn, path: string, isDir: boolean, event: DragEvent): void {
		const dest = isDir ? path : parentOf(path);
		const moving = dragState?.conn === conn ? (dragState?.paths ?? []) : [];
		if (moving.length > 0) {
			if (moving.includes(dest) || moving.some((p) => dest.startsWith(`${p}/`))) return;
		}
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = moving.length > 0 ? 'move' : 'copy';
		dropTarget = keyOf(conn, dest);
	}

	function onRowDragLeave(): void {
		dropTarget = null;
	}

	async function onRowDrop(
		conn: IdeConn,
		path: string,
		isDir: boolean,
		event: DragEvent,
	): Promise<void> {
		event.preventDefault();
		const dest = isDir ? path : parentOf(path);
		dropTarget = null;
		const external = event.dataTransfer ? Array.from(event.dataTransfer.files ?? []) : [];
		if (external.length > 0) {
			await doUploadFiles(conn, dest, external);
			return;
		}
		const moving = dragState;
		dragState = null;
		if (!moving || moving.paths.length === 0) return;
		ide.setClipboard({ mode: 'cut', paths: [...moving.paths], conn: moving.conn });
		await doPaste(conn, dest);
	}

	function onRootDragOver(conn: IdeConn, event: DragEvent): void {
		if ((event.target as HTMLElement | null)?.closest?.('[role="treeitem"]')) return;
		if ((event.dataTransfer?.types ?? []).includes('Files')) {
			event.preventDefault();
			if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
			dropTarget = keyOf(conn, '');
		}
	}

	async function onRootDrop(conn: IdeConn, event: DragEvent): Promise<void> {
		if ((event.currentTarget as HTMLElement | null)?.closest?.('[role="treeitem"]')) return;
		event.preventDefault();
		dropTarget = null;
		const external = event.dataTransfer ? Array.from(event.dataTransfer.files ?? []) : [];
		if (external.length > 0) await doUploadFiles(conn, '', external);
		dragState = null;
	}
</script>

{#snippet node(conn: IdeConn, dirPath: string, level: number)}
	{#if creating && creating.conn === conn && creating.parent === dirPath}
		<div class="flex items-center gap-1 px-1 py-0.5" data-inline-edit>
			<Icon
				name={creating.isDir ? 'folder' : iconForFile(newName)}
				size="sm"
				class="text-muted-foreground"
			/>
			<Input
				size="sm"
				class="min-w-0 flex-1"
				bind:element={createInput}
				bind:value={newName}
				placeholder={creating.isDir ? t('page.ide.folderName') : t('page.ide.fileName')}
				onblur={() => {
					if (creating) creating = null;
				}}
				onkeydown={(e) => {
					if (e.key === 'Enter') void commitCreate();
					else if (e.key === 'Escape') creating = null;
				}}
			/>
		</div>
	{/if}
	{@const listed = visibleEntries(conn, dirPath)}
	{#each listed.shown as entry (entry.path)}
		{@const isOpen = expanded.has(keyOf(conn, entry.path))}
		{@const dirty = entry.is_dir ? false : ide.isDirty(conn, entry.path)}
		{@const decoration = rowDecoration(conn, entry.path, entry.is_dir)}
		{@const tooltip = decoration
			? decorationTooltip(decoration, dirty)
			: dirty
				? t('page.ide.unsaved')
				: ''}
		{@const selected = ide.isSelected(entry.path, conn)}
		{@const cut = isCut(conn, entry.path)}
		{@const isDrop = dropTarget === keyOf(conn, entry.path)}
		{@const ignored = isIgnoredPath(conn, entry.path)}
		{@const nested = entry.is_dir && isNestedRepo(conn, entry.path)}
		<div
			role="treeitem"
			aria-selected={selected || ide.activeKey === keyOf(conn, entry.path)}
			aria-expanded={entry.is_dir ? isOpen : undefined}
			aria-level={level + 1}
			data-path={entry.path}
			data-isdir={entry.is_dir ? 'true' : 'false'}
			data-conn={conn}
			tabindex={0}
			draggable="true"
			ondragstart={(e) => onRowDragStart(conn, entry.path, e)}
			ondragover={(e) => onRowDragOver(conn, entry.path, entry.is_dir, e)}
			ondragleave={onRowDragLeave}
			ondrop={(e) => void onRowDrop(conn, entry.path, entry.is_dir, e)}
			onkeydown={(e) => {
				openMenuKeyboard(conn, e, entry.path, entry.is_dir);
				if (e.key === 'Enter' && !(e.target instanceof HTMLInputElement)) {
					void openEntry(conn, entry.path, entry.is_dir, true);
				} else if (e.key === ' ' && !(e.target instanceof HTMLInputElement)) {
					e.preventDefault();
					const current = ide.selectedConn === conn ? ide.selectedPaths : [];
					const next = new SvelteSet(current);
					if (next.has(entry.path)) next.delete(entry.path);
					else next.add(entry.path);
					ide.setSelection([...next], conn);
					ide.anchorPath = entry.path;
				} else if (e.key === 'ArrowRight' && entry.is_dir && !isOpen) {
					toggle(conn, entry.path);
				} else if (e.key === 'ArrowLeft' && entry.is_dir && isOpen) {
					toggle(conn, entry.path);
				}
			}}
		>
			<div
				class="group relative flex h-[var(--ide-tree-row-height)] w-full items-center gap-1 rounded-md px-1 text-body hover:bg-[hsl(var(--state-hover))] {ide.activeKey ===
				keyOf(conn, entry.path)
					? 'bg-[hsl(var(--state-selected))] text-foreground'
					: selected
						? 'bg-[hsl(var(--state-selected))]'
						: ''} {cut ? 'opacity-50' : ''} {ignored ? 'opacity-50' : ''} {isDrop
					? 'ring-2 ring-primary'
					: ''}"
			>
				{#if entry.is_dir}
					<button
						type="button"
						class="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
						onclick={(e) => handleRowClick(conn, e, entry.path, true)}
						ondblclick={() => toggle(conn, entry.path)}
					>
						<Icon
							name={isOpen ? 'chevron-down' : 'chevron-right'}
							size="sm"
							class="shrink-0 text-muted-foreground"
						/>
						<Icon
							name={iconForEntry(entry.path, true)}
							size="sm"
							class="shrink-0 text-muted-foreground"
						/>
						<span class="min-w-0 flex-1 truncate {decoration?.textClass ?? ''}"
							>{entry.name || '/'}</span
						>
						{#if nested}
							<span class="shrink-0 text-muted-foreground" title={t('domain.git.view.nestedRepo')}>
								<Icon name="layers" size="xs" />
							</span>
						{/if}
						{#if decoration?.letter}
							<span
								class="w-4 shrink-0 text-center font-mono text-micro font-semibold {decoration.letterClass}"
								title={tooltip}
								aria-label={tooltip}>{decoration.letter}</span
							>
						{:else if decoration?.hasErrors || decoration?.hasWarnings}
							<span
								class="w-4 shrink-0 text-center font-mono text-micro font-semibold {decoration.letterClass}"
								title={tooltip}
								aria-label={tooltip}>●</span
							>
						{/if}
					</button>
				{:else}
					<button
						type="button"
						class="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
						onclick={(e) => handleRowClick(conn, e, entry.path, false)}
						ondblclick={() => void openEntry(conn, entry.path, false, false)}
					>
						<span class="w-4 shrink-0"></span>
						<Icon
							name={iconForEntry(entry.path, false)}
							size="sm"
							class="shrink-0 text-muted-foreground"
						/>
						<span class="min-w-0 flex-1 truncate {decoration?.textClass ?? ''}">{entry.name}</span>
						{#if ignored}
							<span class="shrink-0 text-micro text-muted-foreground">{t('page.ide.ignored')}</span>
						{/if}
						{#if dirty}
							<span
								class="h-1.5 w-1.5 shrink-0 rounded-full bg-warning"
								title={t('page.ide.unsaved')}
							></span>
						{/if}
						{#if decoration?.letter}
							<span
								class="w-4 shrink-0 text-center font-mono text-micro font-semibold {decoration.letterClass}"
								title={tooltip || undefined}
								aria-label={tooltip || undefined}>{decoration.letter}</span
							>
						{:else if decoration?.hasErrors || decoration?.hasWarnings}
							<span
								class="w-4 shrink-0 text-center font-mono text-micro font-semibold {decoration.letterClass}"
								title={tooltip || undefined}
								aria-label={tooltip || undefined}>●</span
							>
						{/if}
					</button>
				{/if}
				<span
					class="pointer-events-none absolute top-1/2 right-1 flex -translate-y-1/2 items-center rounded-md bg-[hsl(var(--card))] px-0.5 shadow-card opacity-0 transition-opacity duration-150 group-hover:pointer-events-auto group-hover:opacity-100 group-focus-within:pointer-events-auto group-focus-within:opacity-100"
				>
					<IconButton
						icon="pencil"
						label={t('page.ide.rename')}
						compact
						variant="ghost"
						onclick={() => startRename(conn, entry.path)}
					/>
					<IconButton
						icon="trash"
						label={t('page.ide.delete')}
						compact
						variant="ghost"
						onclick={() => requestRemove(conn, effectiveTargets(conn, entry.path), entry.is_dir)}
					/>
				</span>
			</div>

			{#if renaming && renaming.conn === conn && renaming.path === entry.path}
				<div class="flex items-center gap-1 py-0.5 pl-8 pr-1" data-inline-edit>
					<Input
						size="sm"
						class="min-w-0 flex-1"
						bind:element={renameInput}
						bind:value={renameValue}
						onblur={() => {
							if (renaming && renaming.conn === conn && renaming.path === entry.path)
								renaming = null;
						}}
						onkeydown={(e) => {
							if (e.key === 'Enter') void commitRename(conn, entry.path);
							else if (e.key === 'Escape') renaming = null;
						}}
					/>
				</div>
			{/if}

			{#if entry.is_dir && isOpen}
				{@const childState = ide.dirState(conn, entry.path)}
				<div class="ml-3 border-l border-border pl-1">
					{#if childState.loading && !childState.entries}
						<p class="px-2 py-1 text-micro text-muted-foreground">{t('common.loading')}</p>
					{:else if childState.error}
						<p class="px-2 py-1 text-micro text-destructive">{childState.error}</p>
					{:else}
						{@render node(conn, entry.path, level + 1)}
					{/if}
				</div>
			{/if}
		</div>
	{/each}
	{#if listed.overflow > 0}
		<p class="px-2 py-1 text-micro text-muted-foreground">
			{t('page.ide.dirOverflow', { count: listed.overflow })}
		</p>
	{/if}
{/snippet}

<div class="flex h-full min-h-0 flex-col">
	<div class="border-b border-border px-2 py-1.5">
		<Input
			bind:value={filter}
			placeholder={t('page.ide.filterFiles')}
			aria-label={t('page.ide.filterFiles')}
		/>
	</div>

	{#if ide.selectedPaths.length > 0 || ide.clipboard}
		<div
			class="flex items-center gap-1 border-b border-border px-2 py-1 text-micro text-muted-foreground"
		>
			{#if ide.selectedPaths.length > 0}
				<span class="min-w-0 flex-1 truncate">
					{t('page.ide.selectedCount', { count: ide.selectedPaths.length })}
				</span>
				<button
					type="button"
					class="cursor-pointer rounded px-1 underline hover:no-underline"
					onclick={() => ide.clearSelection()}
				>
					{t('page.ide.clearSelection')}
				</button>
			{/if}
			{#if ide.clipboard}
				<span class="shrink-0 truncate" title={ide.clipboard.paths.join(', ')}>
					{ide.clipboard.mode === 'cut'
						? t('page.ide.clipboardCut', { count: ide.clipboard.paths.length })
						: t('page.ide.clipboardCopy', { count: ide.clipboard.paths.length })}
				</span>
			{/if}
		</div>
	{/if}

	{#if actionError}
		<p
			class="border-b border-destructive/30 bg-destructive/10 px-3 py-1 text-micro text-destructive"
		>
			{actionError}
		</p>
	{/if}

	<div
		class="min-h-0 flex-1 overflow-y-auto px-1 py-1"
		role="tree"
		tabindex={0}
		aria-label={t('page.ide.fileTree')}
		style={treeRowHeightStyle}
		onpointerdown={(e) => {
			if ((e.target as HTMLElement | null)?.closest?.('[data-inline-edit]')) return;
			if (creating ?? renaming) cancelInlineEdit();
		}}
		onkeydown={(e) => {
			if (e.key === 'Escape' && (creating ?? renaming)) cancelInlineEdit();
		}}
	>
		{#each sections as conn (conn)}
			<div
				role="group"
				aria-label={sectionLabel(conn)}
				ondragover={(e) => onRootDragOver(conn, e)}
				ondrop={(e) => void onRootDrop(conn, e)}
				oncontextmenu={(e) => {
					e.preventDefault();
					const item = (e.target as HTMLElement | null)?.closest?.('[data-path]');
					if (item) {
						openMenu(
							(item.getAttribute('data-conn') ?? conn) as IdeConn,
							e,
							item.getAttribute('data-path') ?? '',
							item.getAttribute('data-isdir') === 'true',
						);
						return;
					}
					openMenu(conn, e, '', true);
				}}
			>
				{#if sections.length > 1}
					<div class="flex items-center gap-1.5 px-1 py-1">
						<Icon name="folder" size="sm" class="shrink-0 text-muted-foreground" />
						<span class="min-w-0 flex-1 truncate text-body font-medium text-foreground">
							{sectionLabel(conn)}
						</span>
						<span
							class="min-w-0 max-w-32 truncate font-mono text-micro text-muted-foreground"
							title={conn || sectionLabel(conn)}>{conn}</span
						>
						<IconButton
							icon="refresh"
							label={t('common.refresh')}
							compact
							variant="ghost"
							onclick={() => {
								void ide.loadDir(conn, '', true);
								void ide.refreshGit(conn);
							}}
						/>
					</div>
				{/if}
				{@render node(conn, '', 0)}
			</div>
		{/each}
	</div>
</div>

<input type="file" multiple class="hidden" bind:this={fileInput} onchange={onPickerChange} />

{#if menu}
	<ContextMenu
		x={menu.x}
		y={menu.y}
		title={menuTitle()}
		items={menuItems()}
		onaction={handleMenuAction}
		onclose={() => (menu = null)}
	/>
{/if}

<Dialog
	bind:open={deleteOpen}
	title={t('page.ide.delete')}
	description={pendingDelete && pendingDelete.paths.length > 0 ? deleteDescription() : undefined}
>
	<div class="flex justify-end gap-2 p-4">
		<Button size="sm" variant="ghost" onclick={cancelRemove}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="default" onclick={() => void confirmRemove()}>
			{t('common.delete')}
		</Button>
	</div>
</Dialog>

<Dialog
	open={pendingOverwrite !== null}
	title={t('page.ide.overwriteTitle')}
	description={pendingOverwrite
		? t('page.ide.overwriteDesc', { names: pendingOverwrite.conflicts.slice(0, 3).join(', ') })
		: undefined}
	onclose={() => (pendingOverwrite = null)}
>
	<div class="flex justify-end gap-2 p-4">
		<Button size="sm" variant="ghost" onclick={() => (pendingOverwrite = null)}>
			{t('page.ide.skipConflicts')}
		</Button>
		<Button size="sm" variant="default" onclick={() => void confirmOverwriteAll()}>
			{t('page.ide.overwriteAll')}
		</Button>
	</div>
</Dialog>
