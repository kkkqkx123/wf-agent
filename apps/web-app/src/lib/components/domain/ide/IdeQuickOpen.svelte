<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Kbd from '#lib/ui/components/Kbd.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import { ide } from '#lib/stores/ide.svelte';
	import { getFsTreeIndex, filterFsTree, type FsTreeIndex } from '#lib/utils/fs-tree-index';
	import { searchWorkspaceSymbols, type LspSymbolHit } from '#lib/ide/lsp-providers';
	import { runEditorAction } from '#lib/ide/editor-actions';
	import { shortWorkspaceName } from '#lib/api/client';
	import { t } from '#lib/i18n';

	interface Props {
		open?: boolean;
	}

	let { open = $bindable(false) }: Props = $props();

	interface QuickItem {
		id: string;
		label: string;
		hint: string;
		icon: IconName;
		conn?: string;
		run: () => void;
	}

	let query = $state('');
	let rawIndex = $state(0);
	let inputEl: HTMLInputElement | null = $state(null);
	let fileEntries = $state<Array<FsTreeIndex['entries'][number] & { conn: string }>>([]);
	let truncated = $state(false);
	let loadingIndex = $state(false);
	let loadedKey = $state('');

	const commandMode = $derived(query.trimStart().startsWith('>'));
	const symbolMode = $derived(query.trimStart().startsWith('#'));
	const symbolNeedle = $derived(symbolMode ? query.trimStart().slice(1).trim() : '');
	let symbolHits = $state<Array<LspSymbolHit & { conn: string }>>([]);

	$effect(() => {
		if (!symbolMode || symbolNeedle.length < 1) {
			symbolHits = [];
			return;
		}
		const current = ide.active();
		const conn = current?.conn ?? '';
		const languageId = current?.language ?? '';
		const needle = symbolNeedle;
		let cancelled = false;
		const timer = setTimeout(() => {
			void searchWorkspaceSymbols(conn, languageId, needle).then((hits) => {
				if (!cancelled) symbolHits = hits.map((hit) => ({ ...hit, conn }));
			});
		}, 250);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});
	const needle = $derived(commandMode ? query.trimStart().slice(1).trim() : query.trim());

	/** Split a `path:line:col` target without treating Windows-like colons
	 * specially; quick open only addresses workspace-relative paths. */
	function parseTarget(raw: string): { path: string; line: number | null; col: number | null } {
		const match = /^(.*?)(?::(\d+))?(?::(\d+))?$/.exec(raw);
		if (!match) return { path: raw, line: null, col: null };
		return {
			path: match[1] || raw,
			line: match[2] ? Number(match[2]) : null,
			col: match[3] ? Number(match[3]) : null,
		};
	}

	function close(): void {
		open = false;
	}

	function openTarget(raw: string, conn?: string): void {
		const target = parseTarget(raw);
		if (!target.path) return;
		close();
		void ide.openFile(target.path, false, target.line, target.col, conn);
	}

	const commands = $derived<QuickItem[]>([
		{
			id: 'cmd:search',
			label: t('page.ide.searchTitle'),
			hint: t('page.ide.searchDesc'),
			icon: 'search',
			run: () => {
				close();
				ide.setSidebarOpen(true);
				ide.sidebarView = 'search';
				ide.searchTab = 'content';
			},
		},
		{
			id: 'cmd:sidebar',
			label: t('page.ide.commandToggleSidebar'),
			hint: t('page.ide.sidebarFiles'),
			icon: 'panel-left',
			run: () => {
				close();
				ide.setSidebarOpen(!ide.sidebarOpen);
			},
		},
		{
			id: 'cmd:terminal',
			label: t('page.ide.commandToggleTerminal'),
			hint: t('page.ide.showTerminal'),
			icon: 'terminal',
			run: () => {
				close();
				ide.setTerminalOpen(!ide.terminalOpen);
			},
		},
		{
			id: 'cmd:history',
			label: t('page.ide.commandToggleHistory'),
			hint: t('page.ide.historyTitle'),
			icon: 'history',
			run: () => {
				close();
				ide.setSidebarOpen(true);
				ide.sidebarView = 'git';
			},
		},
		{
			id: 'cmd:save',
			label: t('page.ide.saveFile'),
			hint: t('page.ide.saveAll'),
			icon: 'check',
			run: () => {
				close();
				ide.requestCommand('saveFile');
			},
		},
		{
			id: 'cmd:saveAll',
			label: t('page.ide.saveAll'),
			hint: '',
			icon: 'check-circle',
			run: () => {
				close();
				ide.requestCommand('saveAll');
			},
		},
		{
			id: 'cmd:formatDocument',
			label: t('page.ide.commandFormatDocument'),
			hint: '',
			icon: 'code',
			run: () => {
				close();
				runEditorAction('editor.action.formatDocument');
			},
		},
		{
			id: 'cmd:formatSelection',
			label: t('page.ide.commandFormatSelection'),
			hint: '',
			icon: 'code',
			run: () => {
				close();
				runEditorAction('editor.action.formatSelection');
			},
		},
		{
			id: 'cmd:renameSymbol',
			label: t('page.ide.commandRenameSymbol'),
			hint: '',
			icon: 'pencil',
			run: () => {
				close();
				runEditorAction('editor.action.rename');
			},
		},
		{
			id: 'cmd:goToDefinition',
			label: t('page.ide.commandGoToDefinition'),
			hint: '',
			icon: 'link',
			run: () => {
				close();
				runEditorAction('editor.action.revealDefinition');
			},
		},
		{
			id: 'cmd:findReferences',
			label: t('page.ide.commandFindReferences'),
			hint: '',
			icon: 'search',
			run: () => {
				close();
				runEditorAction('editor.action.goToReferences');
			},
		},
		{
			id: 'cmd:quickFix',
			label: t('page.ide.commandQuickFix'),
			hint: '',
			icon: 'sparkles',
			run: () => {
				close();
				runEditorAction('editor.action.quickFix');
			},
		},
		{
			id: 'cmd:fileSymbols',
			label: t('page.ide.commandFileSymbols'),
			hint: '',
			icon: 'hash',
			run: () => {
				close();
				runEditorAction('editor.action.quickOutline');
			},
		},
		{
			id: 'cmd:goToLine',
			label: t('page.ide.commandGoToLine'),
			hint: '',
			icon: 'arrow-right',
			run: () => {
				close();
				runEditorAction('editor.action.gotoLine');
			},
		},
		{
			id: 'cmd:newFile',
			label: t('page.ide.newFile'),
			hint: '',
			icon: 'plus',
			run: () => {
				close();
				ide.setSidebarOpen(true);
				ide.requestRootCreate(false);
			},
		},
		{
			id: 'cmd:newFolder',
			label: t('page.ide.newFolder'),
			hint: '',
			icon: 'folder',
			run: () => {
				close();
				ide.setSidebarOpen(true);
				ide.requestRootCreate(true);
			},
		},
		{
			id: 'cmd:reveal',
			label: t('page.ide.locateInTree'),
			hint: '',
			icon: 'folder',
			run: () => {
				close();
				ide.requestCommand('reveal');
			},
		},
		{
			id: 'cmd:git',
			label: t('page.ide.commandGoGit'),
			hint: '',
			icon: 'git-commit',
			run: () => {
				close();
				void goto(resolve('/git'));
			},
		},
		{
			id: 'cmd:settings',
			label: t('page.ide.commandSettings'),
			hint: '',
			icon: 'sliders',
			run: () => {
				close();
				void goto(resolve('/settings'));
			},
		},
	]);

	const items = $derived.by<QuickItem[]>(() => {
		if (symbolMode) {
			return symbolHits.slice(0, 14).map((hit) => ({
				id: `sym:${hit.conn}\n${hit.path}:${hit.line}:${hit.name}`,
				label: hit.name,
				hint: `${hit.path}:${hit.line}`,
				icon: 'file' as IconName,
				run: () => openTarget(`${hit.path}:${hit.line}:${hit.column}`, hit.conn),
			}));
		}
		if (commandMode) {
			const filtered = needle
				? commands.filter(
						(item) =>
							item.label.toLowerCase().includes(needle.toLowerCase()) ||
							item.hint.toLowerCase().includes(needle.toLowerCase()),
					)
				: commands;
			return filtered;
		}
		if (needle.length < 2) {
			return ide.tabs
				.slice()
				.reverse()
				.slice(0, 8)
				.map((tab) => ({
					id: `recent:${tab.conn}\n${tab.path}`,
					label: tab.path.split('/').pop() ?? tab.path,
					hint:
						tab.conn && tab.conn !== ide.mainDir()
							? `${shortWorkspaceName(tab.conn) || tab.conn} · ${tab.path}`
							: tab.path,
					icon: 'file' as IconName,
					run: () => openTarget(tab.path, tab.conn),
				}));
		}
		return filterFsTree(fileEntries, needle, 14)
			.filter((entry) => !entry.is_dir)
			.map((entry) => ({
				id: `file:${entry.conn}\n${entry.path}`,
				label: entry.path.split('/').pop() ?? entry.path,
				hint:
					entry.conn && entry.conn !== ide.mainDir()
						? `${shortWorkspaceName(entry.conn) || entry.conn} · ${entry.path}`
						: entry.path,
				icon: 'file' as IconName,
				run: () => openTarget(entry.path, entry.conn),
			}));
	});

	const activeIndex = $derived(Math.min(rawIndex, Math.max(0, items.length - 1)));

	const sectionLabel = $derived(
		commandMode
			? t('page.ide.quickOpenCommands')
			: needle.length < 2
				? t('page.ide.quickOpenRecent')
				: '',
	);

	async function loadIndex(): Promise<void> {
		const conns = ide.connectionDirs();
		const key = conns.join('\n');
		if (loadedKey === key && fileEntries.length > 0) return;
		loadingIndex = true;
		try {
			const merged: Array<FsTreeIndex['entries'][number] & { conn: string }> = [];
			let cut = false;
			for (const conn of conns) {
				const label = shortWorkspaceName(conn) || conn || 'workspace';
				const index = await getFsTreeIndex(label, conn || undefined);
				for (const entry of index.entries) merged.push({ ...entry, conn });
				cut = cut || index.truncated;
			}
			fileEntries = merged;
			truncated = cut;
			loadedKey = key;
		} catch {
			fileEntries = [];
			truncated = false;
		} finally {
			loadingIndex = false;
		}
	}

	function onkeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape') {
			event.preventDefault();
			close();
		} else if (event.key === 'ArrowDown') {
			event.preventDefault();
			rawIndex = (activeIndex + 1) % Math.max(1, items.length);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			rawIndex = (activeIndex - 1 + items.length) % Math.max(1, items.length);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			items[activeIndex]?.run();
		}
	}

	let wasOpen = false;
	$effect(() => {
		if (open === wasOpen) return;
		wasOpen = open;
		if (!open) return;
		query = '';
		rawIndex = 0;
		untrack(() => {
			void loadIndex();
			void tick().then(() => inputEl?.focus());
		});
	});

	$effect(() => {
		// Keep the highlight inside range when results shrink.
		if (rawIndex > items.length - 1) rawIndex = Math.max(0, items.length - 1);
	});
</script>

{#if open}
	<div
		class="fixed inset-0 z-overlay flex items-start justify-center bg-overlay px-4 pt-[10vh]"
		role="presentation"
		onclick={(event) => {
			if (event.target === event.currentTarget) close();
		}}
	>
		<div
			class="animate-ide-pop w-full max-w-xl overflow-hidden surface-float rounded-xl"
			role="dialog"
			aria-modal="true"
			aria-label={t('page.ide.quickOpenTitle')}
		>
			<div class="flex items-center gap-2 border-b border-border px-3">
				<Icon
					name={commandMode ? 'command' : 'search'}
					size="md"
					class="shrink-0 text-muted-foreground"
				/>
				<input
					bind:this={inputEl}
					bind:value={query}
					{onkeydown}
					placeholder={commandMode
						? t('layout.commandPalette.commandPlaceholder')
						: t('page.ide.quickOpenPlaceholder')}
					aria-label={t('page.ide.quickOpenTitle')}
					class="h-11 min-w-0 flex-1 bg-transparent text-body text-foreground placeholder:text-muted-foreground focus-visible:outline-none"
				/>
				<Kbd>{t('common.esc')}</Kbd>
			</div>

			<div class="max-h-80 overflow-y-auto p-1">
				{#if sectionLabel}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground">
						{sectionLabel}
					</p>
				{/if}
				{#if loadingIndex && needle.length >= 2 && !commandMode}
					<p class="px-2 py-6 text-center text-caption text-muted-foreground">
						{t('common.loading')}
					</p>
				{:else if items.length === 0}
					<p class="px-2 py-6 text-center text-caption text-muted-foreground">
						{commandMode ? t('layout.commandPalette.noCommands') : t('page.ide.quickOpenEmpty')}
					</p>
				{:else}
					{#each items as item, index (item.id)}
						<button
							type="button"
							onclick={item.run}
							onmouseenter={() => (rawIndex = index)}
							class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors {index ===
							activeIndex
								? 'bg-[hsl(var(--state-selected))] text-foreground'
								: 'hover:bg-[hsl(var(--state-hover))]'}"
						>
							<Icon name={item.icon} size="sm" class="shrink-0 text-muted-foreground" />
							<span class="min-w-0 flex-1 truncate text-body">{item.label}</span>
							<span class="shrink-0 truncate text-micro text-muted-foreground">{item.hint}</span>
						</button>
					{/each}
					{#if truncated && !commandMode}
						<p class="px-2 py-1 text-micro text-muted-foreground">
							{t('page.ide.quickOpenTruncated')}
						</p>
					{/if}
				{/if}
			</div>

			<p class="border-t border-border px-3 py-1 text-micro text-muted-foreground">
				{t('page.ide.quickOpenHint')} · &gt;
				{t('layout.commandPalette.commandMode')}
			</p>
		</div>
	</div>
{/if}
