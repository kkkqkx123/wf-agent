<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import { NAV_ITEMS } from '#lib/config/navigation';
	import { resolveAppPath } from '#lib/utils/route';
	import { listUnifiedExecutions } from '#lib/services/executions';
	import { listWorkflows } from '#lib/services/workflows';
	import { listAgentLoops } from '#lib/services/agent-loops';
	import { unifiedSearch, type SearchHit } from '#lib/services/search';
	import { buildIdeUrl } from '#lib/utils/ide-url';
	import { filterFsTree, getFsTreeIndex } from '#lib/utils/fs-tree-index';
	import { ide, type IdeCommand } from '#lib/stores/ide.svelte';
	import type { AgentLoop, Execution, Workflow } from '#lib/types/models';
	import { ui } from '#lib/stores/ui.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { cn } from '#lib/ui/cn';
	import { t, type MessageKey } from '#lib/i18n';

	// Group names double as filter tokens, so they stay internal ids and are
	// translated only at render time.
	const GROUP_LABEL: Record<string, MessageKey> = {
		Navigate: 'layout.commandPalette.groupNavigate',
		Files: 'layout.commandPalette.groupFiles',
		IDE: 'layout.commandPalette.groupIde',
		Executions: 'layout.commandPalette.groupExecutions',
		Workflows: 'layout.commandPalette.groupWorkflows',
		'Agent loops': 'layout.commandPalette.groupLoops',
		Search: 'layout.commandPalette.groupSearch',
		Commands: 'layout.commandPalette.commandMode',
	};

	interface CommandItem {
		id: string;
		label: string;
		group: string;
		icon: IconName;
		hint: string;
		run: () => void;
	}

	let query = $state('');
	let rawIndex = $state(0);
	const commandMode = $derived(query.trimStart().startsWith('>'));
	let executions = $state<Execution[]>([]);
	let workflows = $state<Workflow[]>([]);
	let agentLoops = $state<AgentLoop[]>([]);
	let remoteHits = $state<SearchHit[]>([]);
	let fileHits = $state<Array<{ path: string; is_dir: boolean; conn: string }>>([]);
	let fileTruncated = $state(false);

	$effect(() => {
		if (!ui.commandOpen) return;
		if (executions.length > 0 && workflows.length > 0 && agentLoops.length > 0) return;
		void Promise.all([
			listUnifiedExecutions({ limit: 50 })
				.then((page) => {
					executions = page.items;
				})
				.catch(() => {}),
			listWorkflows({ limit: 50 })
				.then((page) => {
					workflows = page.items;
				})
				.catch(() => {}),
			listAgentLoops({ limit: 50 })
				.then((page) => {
					agentLoops = page.items;
				})
				.catch(() => {}),
		]);
	});

	$effect(() => {
		const needle = query.trim();
		if (!ui.commandOpen || commandMode || needle.length < 2) {
			fileHits = [];
			fileTruncated = false;
			return;
		}
		let cancelled = false;
		const timer = setTimeout(() => {
			const conns = ide.connectionDirs();
			void Promise.all(
				conns.map(async (conn) => {
					const label = conn || 'workspace';
					const index = await getFsTreeIndex(label, conn || undefined);
					return { conn, index };
				}),
			)
				.then((parts) => {
					if (cancelled) return;
					const merged: Array<{ path: string; is_dir: boolean; conn: string }> = [];
					let cut = false;
					for (const { conn, index } of parts) {
						cut = cut || index.truncated;
						for (const entry of filterFsTree(index.entries, needle, 10)) {
							merged.push({ path: entry.path, is_dir: entry.is_dir, conn });
						}
					}
					fileTruncated = cut;
					fileHits = merged.slice(0, 10);
				})
				.catch(() => {
					if (!cancelled) {
						fileHits = [];
						fileTruncated = false;
					}
				});
		}, 200);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	$effect(() => {
		const needle = query.trim();
		if (commandMode || !needle) {
			remoteHits = [];
			return;
		}
		let cancelled = false;
		const timer = setTimeout(() => {
			void unifiedSearch({ q: needle, limit: 20 })
				.then((outcome) => {
					if (!cancelled) remoteHits = outcome.items;
				})
				.catch(() => {
					if (!cancelled) remoteHits = [];
				});
		}, 300);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	function dismiss(): void {
		ui.setCommandOpen(false);
	}

	function runIdeCommand(command: IdeCommand): void {
		dismiss();
		ide.requestCommand(command);
		if (!page.url.pathname.startsWith('/ide')) void goto(resolve('/ide'));
	}

	function runIdeToggle(panel: 'sidebar' | 'terminal' | 'history'): void {
		dismiss();
		if (!page.url.pathname.startsWith('/ide')) {
			void goto(resolve('/ide'));
			return;
		}
		if (panel === 'sidebar') ide.setSidebarOpen(!ide.sidebarOpen);
		else if (panel === 'terminal') ide.setTerminalOpen(!ide.terminalOpen);
		else ide.setHistoryOpen(!ide.historyOpen);
	}

	const commandItems = $derived<CommandItem[]>([
		{
			id: 'cmd:quickOpen',
			label: t('layout.commandPalette.commandQuickOpen'),
			group: 'Commands',
			icon: 'search',
			hint: 'Mod+P',
			run: () => runIdeCommand('quickOpen'),
		},
		{
			id: 'cmd:search',
			label: t('layout.commandPalette.commandSearch'),
			group: 'Commands',
			icon: 'search',
			hint: 'Shift+Mod+F',
			run: () => runIdeCommand('focusSearch'),
		},
		{
			id: 'cmd:sidebar',
			label: t('layout.commandPalette.commandToggleSidebar'),
			group: 'Commands',
			icon: 'panel-left',
			hint: 'Mod+B',
			run: () => runIdeToggle('sidebar'),
		},
		{
			id: 'cmd:terminal',
			label: t('layout.commandPalette.commandToggleTerminal'),
			group: 'Commands',
			icon: 'terminal',
			hint: 'Mod+J',
			run: () => runIdeToggle('terminal'),
		},
		{
			id: 'cmd:history',
			label: t('layout.commandPalette.commandToggleHistory'),
			group: 'Commands',
			icon: 'history',
			hint: '',
			run: () => runIdeToggle('history'),
		},
		{
			id: 'cmd:saveAll',
			label: t('layout.commandPalette.commandSaveAll'),
			group: 'Commands',
			icon: 'check',
			hint: 'Shift+Mod+S',
			run: () => runIdeCommand('saveAll'),
		},
		{
			id: 'cmd:theme',
			label: t('layout.commandPalette.commandToggleTheme'),
			group: 'Commands',
			icon: 'sun',
			hint: '',
			run: () => {
				dismiss();
				preferences.setTheme(preferences.theme === 'dark' ? 'light' : 'dark');
			},
		},
		{
			id: 'cmd:quickSettings',
			label: t('layout.topbar.quickSettings'),
			group: 'Commands',
			icon: 'sliders',
			hint: 'Mod+,',
			run: () => {
				dismiss();
				ui.setQuickSettingsOpen(true);
			},
		},
		{
			id: 'cmd:help',
			label: t('layout.commandPalette.commandHelp'),
			group: 'Commands',
			icon: 'info',
			hint: '?',
			run: () => {
				dismiss();
				ui.setHelpOpen(true);
			},
		},
		{
			id: 'cmd:settings',
			label: t('layout.commandPalette.commandSettings'),
			group: 'Commands',
			icon: 'sliders',
			hint: '',
			run: () => {
				dismiss();
				void goto(resolve('/settings'));
			},
		},
	]);

	const items = $derived.by<CommandItem[]>(() => {
		const needle = commandMode
			? query.trimStart().slice(1).trim().toLowerCase()
			: query.trim().toLowerCase();

		if (commandMode) {
			if (!needle) return commandItems;
			return commandItems.filter(
				(item) =>
					item.label.toLowerCase().includes(needle) || item.hint.toLowerCase().includes(needle),
			);
		}

		const nav: CommandItem[] = NAV_ITEMS.map((item) => ({
			id: `nav:${item.href}`,
			label: item.label(),
			group: 'Navigate',
			icon: item.icon,
			hint: item.description(),
			run: () => {
				ui.setCommandOpen(false);
				void goto(resolveAppPath(item.href));
			},
		}));

		const execs: CommandItem[] = executions.map((execution) => ({
			id: `exec:${execution.id}`,
			label: execution.workflowName,
			group: 'Executions',
			icon: 'activity',
			hint: `${execution.id} · ${execution.status}`,
			run: () => {
				ui.setCommandOpen(false);
				void goto(resolve('/executions/[id]', { id: execution.id }));
			},
		}));

		const flows: CommandItem[] = workflows.map((workflow) => ({
			id: `wf:${workflow.id}`,
			label: workflow.name,
			group: 'Workflows',
			icon: 'workflow',
			hint: `v${workflow.version} · ${workflow.category}`,
			run: () => {
				ui.setCommandOpen(false);
				void goto(resolve('/templates/[kind]/[id]', { kind: 'workflow', id: workflow.id }));
			},
		}));

		const loops: CommandItem[] = agentLoops.map((loop) => ({
			id: `loop:${loop.id}`,
			label: loop.name,
			group: 'Agent loops',
			icon: 'loop',
			hint: `${loop.id} · ${loop.status}`,
			run: () => {
				ui.setCommandOpen(false);
				void goto(resolve('/executions/[id]', { id: loop.id }));
			},
		}));

		const remote: CommandItem[] = remoteHits.map((hit) => ({
			id: `search:${hit.type}:${hit.id}`,
			label: hit.label,
			group: 'Search',
			icon: 'search' as IconName,
			hint: hit.matches.slice(0, 2).join(' · ') || hit.type,
			run: () => {
				ui.setCommandOpen(false);
				const target =
					hit.executionId != null
						? resolve('/executions/[id]', { id: hit.executionId })
						: hit.agentLoopId != null
							? resolve('/executions/[id]', { id: hit.agentLoopId })
							: resolve('/');
				void goto(target);
			},
		}));

		const files: CommandItem[] = fileHits
			.filter((hit) => !hit.is_dir)
			.map((hit) => ({
				id: `file:${hit.conn}\n${hit.path}`,
				label: hit.path.split('/').pop() ?? hit.path,
				group: 'Files',
				icon: 'file',
				hint: hit.conn ? `${hit.conn} · ${hit.path}` : hit.path,
				run: () => {
					ui.setCommandOpen(false);
					void goto(buildIdeUrl(hit.path, null, null, hit.conn || null));
				},
			}));

		const ideCommands: CommandItem[] = (
			[
				{
					id: 'ide:focusSearchFiles',
					label: t('page.ide.quickOpenTitle'),
					icon: 'search' as IconName,
					command: 'quickOpen',
				},
				{
					id: 'ide:focusSearchContent',
					label: t('page.ide.searchTitle'),
					icon: 'search' as IconName,
					command: 'focusSearch',
				},
				{
					id: 'ide:newFile',
					label: t('page.ide.newFile'),
					icon: 'plus' as IconName,
					command: 'newFile',
				},
				{
					id: 'ide:newFolder',
					label: t('page.ide.newFolder'),
					icon: 'folder' as IconName,
					command: 'newFolder',
				},
				{
					id: 'ide:saveFile',
					label: t('page.ide.saveFile'),
					icon: 'check' as IconName,
					command: 'saveFile',
				},
				{
					id: 'ide:saveAll',
					label: t('page.ide.saveAll'),
					icon: 'check-circle' as IconName,
					command: 'saveAll',
				},
				{
					id: 'ide:reveal',
					label: t('page.ide.locateInTree'),
					icon: 'folder' as IconName,
					command: 'reveal',
				},
				{
					id: 'ide:copyPath',
					label: t('page.ide.copyPath'),
					icon: 'file' as IconName,
					command: 'copyPath',
				},
				{ id: 'ide:cut', label: t('page.ide.cut'), icon: 'file' as IconName, command: 'cut' },
				{ id: 'ide:copy', label: t('page.ide.copy'), icon: 'file' as IconName, command: 'copy' },
				{ id: 'ide:paste', label: t('page.ide.paste'), icon: 'file' as IconName, command: 'paste' },
				{
					id: 'ide:selectAll',
					label: t('page.ide.selectAll'),
					icon: 'file' as IconName,
					command: 'selectAll',
				},
				{
					id: 'ide:clearSelection',
					label: t('page.ide.clearSelection'),
					icon: 'x' as IconName,
					command: 'clearSelection',
				},
				{
					id: 'ide:upload',
					label: t('page.ide.uploadFiles'),
					icon: 'plus' as IconName,
					command: 'upload',
				},
				{
					id: 'ide:download',
					label: t('page.ide.download'),
					icon: 'file' as IconName,
					command: 'download',
				},
				{
					id: 'ide:toggleHistory',
					label: t('page.ide.historyTitle'),
					icon: 'activity' as IconName,
					command: 'toggleHistory',
				},
				{
					id: 'ide:nextChange',
					label: t('page.ide.nextChange'),
					icon: 'activity' as IconName,
					command: 'nextChange',
				},
				{
					id: 'ide:prevChange',
					label: t('page.ide.prevChange'),
					icon: 'activity' as IconName,
					command: 'prevChange',
				},
				{
					id: 'ide:viewDiff',
					label: t('page.ide.viewDiff'),
					icon: 'activity' as IconName,
					command: 'viewDiff',
				},
			] as Array<{ id: string; label: string; icon: IconName; command: IdeCommand }>
		).map(({ id, label, icon, command }) => ({
			id,
			label,
			group: 'IDE',
			icon,
			hint: '',
			run: () => {
				ui.setCommandOpen(false);
				ide.requestCommand(command);
			},
		}));

		const all = [...nav, ...ideCommands, ...files, ...execs, ...flows, ...loops, ...remote];
		if (!needle) return all.filter((item) => item.group === 'Navigate' || item.group === 'IDE');
		return all.filter(
			(item) =>
				item.label.toLowerCase().includes(needle) || item.hint.toLowerCase().includes(needle),
		);
	});

	const grouped = $derived.by(() => {
		const groups: Array<{ name: string; entries: CommandItem[] }> = [];
		for (const item of items) {
			const existing = groups.find((group) => group.name === item.group);
			if (existing) {
				existing.entries.push(item);
			} else {
				groups.push({ name: item.group, entries: [item] });
			}
		}
		return groups;
	});

	const flat = $derived(grouped.flatMap((group) => group.entries));

	// Keeps the highlight inside range when the result set shrinks.
	const activeIndex = $derived(Math.min(rawIndex, Math.max(0, flat.length - 1)));

	function onkeydown(event: KeyboardEvent): void {
		if (!ui.commandOpen) return;
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			rawIndex = (activeIndex + 1) % Math.max(1, flat.length);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			rawIndex = (activeIndex - 1 + flat.length) % Math.max(1, flat.length);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			flat[activeIndex]?.run();
		}
	}

	$effect(() => {
		if (!ui.commandOpen) {
			query = '';
			rawIndex = 0;
		}
	});
</script>

<Dialog
	bind:open={ui.commandOpen}
	title={t('layout.commandPalette.title')}
	description={t('layout.commandPalette.description')}
	width="34rem"
>
	<div {onkeydown} role="presentation">
		<div class="relative">
			<Icon
				name={commandMode ? 'command' : 'search'}
				size="md"
				class="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
			/>
			<Input
				bind:value={query}
				placeholder={commandMode
					? t('layout.commandPalette.commandPlaceholder')
					: t('layout.commandPalette.placeholder')}
				aria-label={t('layout.commandPalette.searchLabel')}
				class="pl-8"
			/>
		</div>

		<div class="mt-2 max-h-80 overflow-y-auto select-none">
			{#if flat.length === 0}
				<p class="px-2 py-6 text-center text-caption text-muted-foreground">
					{commandMode
						? t('layout.commandPalette.noCommands')
						: t('layout.commandPalette.noMatches')}
				</p>
			{:else}
				{#each grouped as group (group.name)}
					<p class="px-2 py-1 text-micro uppercase tracking-wide text-muted-foreground">
						{t(GROUP_LABEL[group.name] ?? group.name)}
					</p>
					{#each group.entries as item (item.id)}
						{@const index = flat.indexOf(item)}
						<button
							type="button"
							onclick={item.run}
							onmouseenter={() => (rawIndex = index)}
							class={cn(
								'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors',
								index === activeIndex
									? 'bg-[hsl(var(--state-selected))] text-foreground'
									: 'hover:bg-[hsl(var(--state-hover))]',
							)}
						>
							<Icon name={item.icon} size="sm" class="shrink-0 text-muted-foreground" />
							<span class="min-w-0 flex-1 truncate text-body">{item.label}</span>
							<span class="shrink-0 truncate text-micro text-muted-foreground">{item.hint}</span>
						</button>
					{/each}
					{#if group.name === 'Files' && fileTruncated}
						<p class="px-2 py-1 text-micro text-muted-foreground">
							{t('layout.commandPalette.filesTruncated')}
						</p>
					{/if}
				{/each}
			{/if}
		</div>
	</div>
</Dialog>
