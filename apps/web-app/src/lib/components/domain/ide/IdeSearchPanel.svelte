<script lang="ts">
	import { SvelteSet } from 'svelte/reactivity';
	import { ide, type IdeConn } from '#lib/stores/ide.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import { filterFsTree, getFsTreeIndex } from '#lib/utils/fs-tree-index';
	import { shortWorkspaceName } from '#lib/api/client';
	import {
		searchFsContent,
		replaceFsContent,
		readFsFile,
		type FsContentMatch,
	} from '#lib/services/fs';
	import { t } from '#lib/i18n';

	let fileQuery = $state('');
	let fileResults = $state<Array<{ path: string; is_dir: boolean; conn: IdeConn }>>([]);
	let fileTruncated = $state(false);

	let contentQuery = $state('');
	let scope = $state('');
	let include = $state('');
	let caseSensitive = $state(false);
	let wholeWord = $state(false);
	let useRegex = $state(false);
	let matches = $state<Array<FsContentMatch & { conn: IdeConn }>>([]);
	let contentTruncated = $state(false);
	let searching = $state(false);
	let contentError = $state<string | null>(null);
	let contentOffset = $state(0);
	const CONTENT_LIMIT = 100;
	let collapsed = new SvelteSet<string>();
	let fileSelected = $state(0);
	let contentSelected = $state(0);
	let showReplace = $state(false);
	let replaceValue = $state('');
	let replacing = $state(false);
	let replaceNotice = $state<string | null>(null);

	$effect(() => {
		const needle = fileQuery.trim();
		if (ide.searchTab !== 'files' || needle.length < 2) {
			if (needle.length < 2) {
				fileResults = [];
				fileTruncated = false;
			}
			return;
		}
		let cancelled = false;
		const timer = setTimeout(() => {
			const conns = ide.connectionDirs();
			void Promise.all(
				conns.map(async (conn) => {
					const label = shortWorkspaceName(conn) || conn || 'workspace';
					const index = await getFsTreeIndex(label, conn || undefined);
					return { conn, index };
				}),
			)
				.then((parts) => {
					if (cancelled) return;
					const merged: Array<{ path: string; is_dir: boolean; conn: IdeConn }> = [];
					let cut = false;
					for (const { conn, index } of parts) {
						cut = cut || index.truncated;
						for (const entry of filterFsTree(index.entries, needle, 30)) {
							if (!entry.is_dir) merged.push({ path: entry.path, is_dir: false, conn });
						}
					}
					fileTruncated = cut;
					fileResults = merged.slice(0, 30);
					fileSelected = 0;
				})
				.catch(() => {
					if (!cancelled) fileResults = [];
				});
		}, 120);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	/** Monotonic search request id; only the latest round may publish. */
	let searchSeq = 0;

	async function runContentSearch(append = false): Promise<void> {
		const seq = ++searchSeq;
		const needle = contentQuery.trim();
		if (needle.length < 2) {
			matches = [];
			contentTruncated = false;
			contentError = null;
			contentOffset = 0;
			return;
		}
		searching = true;
		try {
			const conns = ide.connectionDirs();
			const settled = await Promise.all(
				conns.map(async (conn) => {
					try {
						const result = await searchFsContent(needle, {
							path: scope.trim(),
							include: include.trim() || undefined,
							caseSensitive,
							wholeWord,
							regex: useRegex,
							offset: append ? contentOffset : 0,
							limit: CONTENT_LIMIT,
							directory: conn || undefined,
						});
						return { conn, result };
					} catch (e) {
						return { conn, error: e };
					}
				}),
			);
			const merged: Array<FsContentMatch & { conn: IdeConn }> = append ? [...matches] : [];
			let cut = append ? contentTruncated : false;
			let firstError: unknown = null;
			for (const part of settled) {
				if ('error' in part) {
					firstError = firstError ?? part.error;
					continue;
				}
				for (const hit of part.result.matches) merged.push({ ...hit, conn: part.conn });
				cut = cut || part.result.truncated;
			}
			if (seq !== searchSeq) return;
			if (merged.length === 0 && firstError !== null) throw firstError;
			matches = merged;
			contentTruncated = cut;
			contentOffset = matches.length;
			contentSelected = 0;
			contentError = null;
		} catch (e) {
			if (seq !== searchSeq) return;
			if (!append) matches = [];
			contentError = e instanceof Error ? e.message : String(e);
		} finally {
			if (seq === searchSeq) searching = false;
		}
	}

	$effect(() => {
		if (ide.searchTab !== 'content') return;
		const needle = contentQuery.trim();
		void scope;
		void include;
		void caseSensitive;
		void wholeWord;
		void useRegex;
		if (needle.length < 2) {
			matches = [];
			contentTruncated = false;
			contentError = null;
			contentOffset = 0;
			return;
		}
		let cancelled = false;
		const timer = setTimeout(() => {
			if (!cancelled) void runContentSearch(false);
		}, 300);
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	const grouped = $derived.by(() => {
		const groups: Array<{
			conn: IdeConn;
			path: string;
			hits: Array<FsContentMatch & { conn: IdeConn }>;
		}> = [];
		for (const hit of matches) {
			const last = groups[groups.length - 1];
			if (last && last.conn === hit.conn && last.path === hit.path) last.hits.push(hit);
			else groups.push({ conn: hit.conn, path: hit.path, hits: [hit] });
		}
		return groups;
	});

	const flatContent = $derived(matches);

	async function openFile(
		path: string,
		conn: IdeConn,
		line?: number | null,
		col?: number | null,
	): Promise<void> {
		await ide.openFile(path, false, line ?? null, col ?? 1, conn);
	}

	async function previewFile(
		path: string,
		conn: IdeConn,
		line?: number | null,
		col?: number | null,
	): Promise<void> {
		try {
			await ide.openFile(path, true, line ?? null, col ?? 1, conn);
		} catch {
			// Preview is best-effort; explicit open surfaces errors.
		}
	}

	/** Adopt freshly written disk content into open, unmodified tabs. */
	async function syncChangedTabs(hits: Array<{ conn: IdeConn; path: string }>): Promise<string[]> {
		const dirty: string[] = [];
		for (const { conn, path } of hits) {
			if (!ide.tabs.some((tab) => tab.conn === conn && tab.path === path)) continue;
			try {
				const file = await readFsFile(path, { directory: conn || undefined });
				const applied = ide.applyExternalWrite(path, file.content, file.hash ?? '', conn);
				if (!applied) dirty.push(path);
			} catch {
				dirty.push(path);
			}
		}
		return dirty;
	}

	async function runReplace(one?: FsContentMatch & { conn?: IdeConn }): Promise<void> {
		const needle = contentQuery.trim();
		if (needle.length < 2 || replacing) return;
		replacing = true;
		replaceNotice = null;
		try {
			const targets = one?.conn !== undefined ? [one.conn] : ide.connectionDirs();
			let total = 0;
			const changed: Array<{ conn: IdeConn; path: string }> = [];
			const skipped: string[] = [];
			for (const conn of targets) {
				const result = await replaceFsContent(needle, replaceValue, {
					path: one ? one.path : scope.trim(),
					include: one ? undefined : include.trim() || undefined,
					caseSensitive,
					regex: useRegex,
					wholeWord,
					targetLine: one?.line,
					targetColumn: one?.column ?? undefined,
					directory: conn || undefined,
				});
				total += result.total;
				for (const file of result.files) changed.push({ conn, path: file.path });
				for (const entry of result.skipped) skipped.push(entry.path);
			}
			const dirty = await syncChangedTabs(changed);
			const byConn = new Map<IdeConn, string[]>();
			for (const entry of changed) {
				const list = byConn.get(entry.conn) ?? [];
				list.push(entry.path);
				byConn.set(entry.conn, list);
			}
			for (const [conn, paths] of byConn) ide.invalidateGit(conn, paths);
			const allSkipped = [...skipped, ...dirty];
			if (total === 0) {
				replaceNotice = t('page.ide.replaceNoMatch');
			} else if (allSkipped.length > 0) {
				replaceNotice = t('page.ide.replacePartial', {
					count: total,
					files: allSkipped.length,
				});
			} else {
				replaceNotice = t('page.ide.replaceDone', { count: total });
			}
			await runContentSearch(false);
		} catch (e) {
			replaceNotice = e instanceof Error ? e.message : String(e);
		} finally {
			replacing = false;
		}
	}

	function toggleGroup(path: string): void {
		if (collapsed.has(path)) collapsed.delete(path);
		else collapsed.add(path);
	}

	function onFileKey(event: KeyboardEvent): void {
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			fileSelected = fileResults.length ? (fileSelected + 1) % fileResults.length : 0;
			const hit = fileResults[fileSelected];
			if (hit) void previewFile(hit.path, hit.conn);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			fileSelected = fileResults.length
				? (fileSelected - 1 + fileResults.length) % fileResults.length
				: 0;
			const hit = fileResults[fileSelected];
			if (hit) void previewFile(hit.path, hit.conn);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			const hit = fileResults[fileSelected];
			if (hit) void openFile(hit.path, hit.conn);
		}
	}

	function onContentKey(event: KeyboardEvent): void {
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			contentSelected = flatContent.length ? (contentSelected + 1) % flatContent.length : 0;
			const hit = flatContent[contentSelected];
			if (hit) void previewFile(hit.path, hit.conn, hit.line, hit.column);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			contentSelected = flatContent.length
				? (contentSelected - 1 + flatContent.length) % flatContent.length
				: 0;
			const hit = flatContent[contentSelected];
			if (hit) void previewFile(hit.path, hit.conn, hit.line, hit.column);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			const hit = flatContent[contentSelected];
			if (hit) void openFile(hit.path, hit.conn, hit.line, hit.column);
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div
		class="flex items-center gap-1 border-b border-border px-2 py-1.5"
		role="tablist"
		aria-label={t('page.ide.sidebarSearch')}
	>
		<button
			type="button"
			role="tab"
			aria-selected={ide.searchTab === 'files'}
			class="flex-1 rounded-md px-2 py-1 text-caption {ide.searchTab === 'files'
				? 'bg-[hsl(var(--state-selected))] text-foreground'
				: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			onclick={() => (ide.searchTab = 'files')}
		>
			{t('page.ide.searchFilesTab')}
		</button>
		<button
			type="button"
			role="tab"
			aria-selected={ide.searchTab === 'content'}
			class="flex-1 rounded-md px-2 py-1 text-caption {ide.searchTab === 'content'
				? 'bg-[hsl(var(--state-selected))] text-foreground'
				: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			onclick={() => (ide.searchTab = 'content')}
		>
			{t('page.ide.searchContentTab')}
		</button>
	</div>

	{#if ide.searchTab === 'files'}
		<div class="flex min-h-0 flex-1 flex-col" onkeydown={onFileKey} role="presentation">
			<div class="border-b border-border p-2">
				<Input
					bind:value={fileQuery}
					placeholder={t('page.ide.quickOpenPlaceholder')}
					aria-label={t('page.ide.quickOpenPlaceholder')}
				/>
			</div>
			<div class="min-h-0 flex-1 overflow-y-auto p-1">
				{#if fileResults.length === 0}
					<p class="px-2 py-6 text-center text-caption text-muted-foreground">
						{t('page.ide.quickOpenEmpty')}
					</p>
				{:else}
					{#each fileResults as hit, index (`${hit.conn}\n${hit.path}`)}
						{@const name = hit.path.split('/').pop() ?? hit.path}
						<button
							type="button"
							onclick={() => void openFile(hit.path, hit.conn)}
							onmouseenter={() => {
								fileSelected = index;
								void previewFile(hit.path, hit.conn);
							}}
							class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left {index ===
							fileSelected
								? 'bg-[hsl(var(--state-selected))] text-foreground'
								: 'hover:bg-[hsl(var(--state-hover))]'}"
						>
							<span class="min-w-0 flex-1 truncate text-body">{name}</span>
							<span
								title={hit.conn || hit.path}
								class="shrink-0 truncate text-micro text-muted-foreground"
							>
								{hit.conn && hit.conn !== ide.mainDir()
									? `${shortWorkspaceName(hit.conn) || hit.conn} · ${hit.path}`
									: hit.path}
							</span>
						</button>
					{/each}
				{/if}
				{#if fileTruncated}
					<p class="px-2 py-1 text-micro text-muted-foreground">
						{t('page.ide.quickOpenTruncated')}
					</p>
				{/if}
			</div>
		</div>
	{:else}
		<div class="flex min-h-0 flex-1 flex-col" onkeydown={onContentKey} role="presentation">
			<div class="space-y-1.5 border-b border-border p-2">
				<Input
					bind:value={contentQuery}
					placeholder={t('page.ide.searchPlaceholder')}
					aria-label={t('page.ide.searchPlaceholder')}
				/>
				<Input
					bind:value={scope}
					size="sm"
					placeholder={t('page.ide.searchPathPlaceholder')}
					aria-label={t('page.ide.searchPathPlaceholder')}
				/>
				<Input
					bind:value={include}
					size="sm"
					placeholder={t('page.ide.searchIncludePlaceholder')}
					aria-label={t('page.ide.searchIncludePlaceholder')}
				/>
				<div class="flex flex-wrap gap-3">
					<Checkbox bind:checked={caseSensitive} label={t('page.ide.searchCaseSensitive')} />
					<Checkbox bind:checked={wholeWord} label={t('page.ide.searchWholeWord')} />
					<Checkbox bind:checked={useRegex} label={t('page.ide.searchRegex')} />
				</div>
				<div class="flex items-center gap-1">
					<button
						type="button"
						class="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-muted-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
						aria-label={t('page.ide.toggleReplace')}
						title={t('page.ide.toggleReplace')}
						aria-expanded={showReplace}
						onclick={() => (showReplace = !showReplace)}
					>
						<span class="text-caption font-mono">{showReplace ? '−' : '+'}</span>
					</button>
					{#if showReplace}
						<Input
							bind:value={replaceValue}
							size="sm"
							placeholder={t('page.ide.replacePlaceholder')}
							aria-label={t('page.ide.replacePlaceholder')}
							class="min-w-0 flex-1"
						/>
						<button
							type="button"
							class="shrink-0 cursor-pointer rounded-md border border-border px-2 py-1 text-caption hover:bg-[hsl(var(--state-hover))] disabled:cursor-not-allowed disabled:opacity-50"
							onclick={() => void runReplace()}
							disabled={replacing || contentQuery.trim().length < 2}
						>
							{replacing ? t('common.loading') : t('page.ide.replaceAll')}
						</button>
					{/if}
				</div>
				{#if replaceNotice}
					<p class="text-micro text-muted-foreground">{replaceNotice}</p>
				{/if}
			</div>
			<div class="min-h-0 flex-1 overflow-y-auto p-1">
				{#if contentError}
					<p class="px-2 py-3 text-caption text-destructive">{contentError}</p>
				{:else if searching && matches.length === 0}
					<p class="px-2 py-6 text-center text-caption text-muted-foreground">
						{t('common.loading')}
					</p>
				{:else if matches.length === 0}
					<p class="px-2 py-6 text-center text-caption text-muted-foreground">
						{t('page.ide.searchEmpty')}
					</p>
				{:else}
					{#each grouped as group (`${group.conn}\n${group.path}`)}
						{@const isCollapsed = collapsed.has(`${group.conn}\n${group.path}`)}
						<div class="rounded-md">
							<button
								type="button"
								onclick={() => toggleGroup(`${group.conn}\n${group.path}`)}
								class="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-caption font-medium hover:bg-[hsl(var(--state-hover))]"
								aria-expanded={!isCollapsed}
							>
								<span class="text-muted-foreground">{isCollapsed ? '▸' : '▾'}</span>
								<span class="min-w-0 flex-1 truncate">
									{#if group.conn && group.conn !== ide.mainDir()}
										<Chip mono class="mr-1">
											{shortWorkspaceName(group.conn) || group.conn}
										</Chip>
									{/if}{group.path}
								</span>
								<span class="shrink-0 text-micro text-muted-foreground">{group.hits.length}</span>
							</button>
							{#if !isCollapsed}
								{#each group.hits as hit (hit.conn + ':' + hit.path + ':' + hit.line + ':' + hit.column)}
									{@const flatIndex = flatContent.indexOf(hit)}
									<div
										class="group flex w-full items-center gap-1 rounded-md pl-6 pr-1 text-left {flatIndex ===
										contentSelected
											? 'bg-[hsl(var(--state-selected))] text-foreground'
											: 'hover:bg-[hsl(var(--state-hover))]'}"
									>
										<button
											type="button"
											class="flex min-w-0 flex-1 flex-col gap-0.5 py-1 text-left"
											onclick={() => void openFile(hit.path, hit.conn, hit.line, hit.column)}
											onmouseenter={() => {
												contentSelected = flatIndex;
												void previewFile(hit.path, hit.conn, hit.line, hit.column);
											}}
										>
											<span class="flex w-full items-baseline gap-2">
												<span class="shrink-0 font-mono text-micro text-muted-foreground">
													{hit.line}{hit.column ? `:${hit.column}` : ''}
												</span>
												<span class="min-w-0 flex-1 truncate font-mono text-micro"
													>{hit.preview}</span
												>
											</span>
										</button>
										{#if showReplace}
											<button
												type="button"
												class="shrink-0 cursor-pointer rounded-md px-1.5 py-0.5 text-micro text-muted-foreground hover:bg-[hsl(var(--state-hover))] hover:text-foreground disabled:opacity-50"
												title={t('page.ide.replaceOne')}
												aria-label={t('page.ide.replaceOne')}
												disabled={replacing}
												onclick={() => void runReplace(hit)}
											>
												{t('page.ide.replaceOne')}
											</button>
										{/if}
									</div>
								{/each}
							{/if}
						</div>
					{/each}
				{/if}
				{#if contentTruncated}
					<p class="px-2 py-1 text-micro text-muted-foreground">{t('page.ide.searchTruncated')}</p>
					<button
						type="button"
						class="mx-2 my-1 rounded-md border border-border px-2 py-1 text-caption hover:bg-[hsl(var(--state-hover))]"
						onclick={() => void runContentSearch(true)}
						disabled={searching}
					>
						{searching ? t('common.loading') : t('page.ide.loadMore')}
					</button>
				{/if}
			</div>
		</div>
	{/if}
</div>
