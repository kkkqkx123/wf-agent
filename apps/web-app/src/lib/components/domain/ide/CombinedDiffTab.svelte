<script lang="ts">
	import { tick } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import {
		getBlame,
		getDiff,
		getDiffRange,
		getGitFile,
		getStagedDiff,
		type BlameLine,
	} from '#lib/services/git';
	import {
		canDiscardSegment,
		canStageSegment,
		combinedSegments,
		combinedTotals,
		discardHunkAction,
		filterSegments,
		lineMatches,
		matchingLines,
		segmentHunks,
		stageHunkAction,
		stepSegment,
		toggleCollapseAll,
		toggleCollapsed,
		type CombinedGroup,
		type CombinedSegment,
	} from '#lib/git/combined-diff';
	import {
		combinedSourceKey,
		type CombinedDiffSource,
		type DiffBase,
	} from '#lib/ide/diff-tabs';
	import { blameLabel } from '#lib/ide/blame';
	import { t } from '#lib/i18n';

	interface Props {
		diffKey: string;
		paneId?: number;
		base: DiffBase;
		conn?: string;
		onOpenInGit?: () => void;
	}

	let { diffKey, base, conn = '', onOpenInGit }: Props = $props();

	const source = $derived<CombinedDiffSource>(
		base.kind === 'combined' ? base.source : { kind: 'uncommitted' },
	);
	const busy = $derived(gitActions.busyFor(conn) !== null);

	let loading = $state(true);
	let error = $state<string | null>(null);
	let segments = $state<CombinedSegment[]>([]);
	let collapsed = $state<Set<string>>(new Set());
	let query = $state('');
	let activeKey = $state('');
	let blameOpen = $state<Record<string, boolean>>({});
	let blameData = $state<Record<string, BlameLine[]>>({});
	let blameLoading = $state<Record<string, boolean>>({});
	let pendingDiscard = $state<{ segment: CombinedSegment; hunkIndex: number } | null>(null);
	let segmentEls: Record<string, HTMLElement | undefined> = {};

	const filtered = $derived(filterSegments(segments, query));
	const totals = $derived(combinedTotals(segments));
	const matchCount = $derived(
		query.trim()
			? filtered.reduce((sum, segment) => sum + matchingLines(segment.file, query).length, 0)
			: 0,
	);

	function originLabel(segment: CombinedSegment): string {
		if (segment.origin === 'unstaged') return t('page.ide.combinedUnstaged');
		if (segment.origin === 'staged') return t('page.ide.combinedStaged');
		if (segment.origin === 'commit') return segment.label.slice(0, 7);
		if (segment.origin === 'range') {
			const [from = '', to = ''] = segment.label.split('..');
			return `${from.slice(0, 7)}..${to.slice(0, 7)}`;
		}
		return segment.label;
	}

	async function loadGroups(
		src: CombinedDiffSource,
		scopeConn: string,
	): Promise<CombinedGroup[]> {
		switch (src.kind) {
			case 'uncommitted': {
				const [unstaged, staged] = await Promise.all([
					getDiff(undefined, scopeConn),
					getStagedDiff(undefined, scopeConn),
				]);
				const groups: CombinedGroup[] = [
					{ origin: 'unstaged', label: 'unstaged', files: unstaged },
					{ origin: 'staged', label: 'staged', files: staged },
				];
				return groups.filter((group) => group.files.length > 0);
			}
			case 'commit': {
				const files = await getDiffRange(src.parent, src.commit, undefined, scopeConn);
				return [{ origin: 'commit', label: src.commit, files }];
			}
			case 'range': {
				const files = await getDiffRange(src.from, src.to, undefined, scopeConn);
				return [{ origin: 'range', label: `${src.from}..${src.to}`, files }];
			}
			case 'commits': {
				const groups = await Promise.all(
					src.commits.map(async (entry) => ({
						origin: 'commit' as const,
						label: entry.commit,
						files: await getDiffRange(entry.parent, entry.commit, undefined, scopeConn),
					})),
				);
				return groups.filter((group) => group.files.length > 0);
			}
		}
	}

	let loadSeq = 0;
	async function load(silent = false): Promise<void> {
		const seq = ++loadSeq;
		if (!silent) {
			loading = true;
			error = null;
			segments = [];
		}
		try {
			const groups = await loadGroups(source, conn);
			if (seq !== loadSeq) return;
			const next = combinedSegments(groups);
			segments = next;
			const keys = new Set(next.map((segment) => segment.key));
			if (!keys.has(activeKey)) activeKey = next[0]?.key ?? '';
			const validCollapsed = new Set([...collapsed].filter((key) => keys.has(key)));
			if (validCollapsed.size !== collapsed.size) collapsed = validCollapsed;
			blameOpen = Object.fromEntries(
				Object.entries(blameOpen).filter(([key]) => keys.has(key)),
			);
			blameData = Object.fromEntries(Object.entries(blameData).filter(([key]) => keys.has(key)));
		} catch (e) {
			if (seq !== loadSeq) return;
			if (!silent) error = e instanceof Error ? e.message : String(e);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	let lastLoadedKey = '';
	let lastLoadedVersion = -1;
	$effect(() => {
		const key = `${diffKey}\n${conn}\n${combinedSourceKey(source)}`;
		const version = ide.gitVersion(conn);
		if (key === lastLoadedKey) {
			if (version === lastLoadedVersion) return;
			lastLoadedVersion = version;
			if (source.kind !== 'uncommitted') return;
			void load(true);
			return;
		}
		lastLoadedKey = key;
		lastLoadedVersion = version;
		void load();
	});

	function selectSegment(key: string): void {
		activeKey = key;
	}

	async function scrollToActive(): Promise<void> {
		await tick();
		segmentEls[activeKey]?.scrollIntoView({ block: 'nearest' });
	}

	function step(delta: 1 | -1): void {
		if (filtered.length === 0) return;
		const index = Math.max(
			0,
			filtered.findIndex((segment) => segment.key === activeKey),
		);
		const next = filtered[stepSegment(index, filtered.length, delta)];
		if (next) {
			activeKey = next.key;
			void scrollToActive();
		}
	}

	function toggleSegment(key: string): void {
		collapsed = toggleCollapsed(collapsed, key);
	}

	function toggleAll(): void {
		collapsed = toggleCollapseAll(
			filtered.map((segment) => segment.key),
			collapsed,
		);
	}

	async function stageSegment(segment: CombinedSegment): Promise<void> {
		if (busy) return;
		const action = stageHunkAction(segment, null);
		if (!action) return;
		try {
			await gitActions.runGitAction({ ...action, directory: conn || undefined });
			await load(true);
		} catch (e) {
			toasts.error(
				segment.origin === 'staged' ? t('page.ide.unstage') : t('page.ide.stage'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function stageHunk(segment: CombinedSegment, hunkIndex: number): Promise<void> {
		if (busy) return;
		const action = stageHunkAction(segment, hunkIndex);
		if (!action) return;
		try {
			await gitActions.runGitAction({ ...action, directory: conn || undefined });
			await load(true);
		} catch (e) {
			toasts.error(
				segment.origin === 'staged' ? t('page.ide.unstageHunk') : t('page.ide.stageHunk'),
				e instanceof Error ? e.message : undefined,
			);
		}
	}

	async function confirmDiscard(): Promise<void> {
		const pending = pendingDiscard;
		pendingDiscard = null;
		if (!pending || busy) return;
		const action = discardHunkAction(pending.segment, pending.hunkIndex);
		if (!action) return;
		try {
			await gitActions.runGitAction({ ...action, directory: conn || undefined });
			await load(true);
		} catch (e) {
			toasts.error(t('page.ide.discardHunk'), e instanceof Error ? e.message : undefined);
		}
	}

	async function toggleBlame(segment: CombinedSegment): Promise<void> {
		const open = !blameOpen[segment.key];
		blameOpen = { ...blameOpen, [segment.key]: open };
		if (!open || blameData[segment.key] || blameLoading[segment.key]) return;
		blameLoading = { ...blameLoading, [segment.key]: true };
		try {
			let rows: BlameLine[] = [];
			if (segment.origin === 'staged') {
				const view = await getGitFile(segment.path, ':staged', conn);
				rows = await getBlame(segment.path, { contents: view.content }, conn);
			} else if (segment.origin === 'commit') {
				rows = await getBlame(segment.path, { rev: segment.label }, conn);
			} else if (segment.origin === 'range') {
				const rev = segment.label.split('..')[1] ?? '';
				rows = await getBlame(segment.path, rev ? { rev } : undefined, conn);
			} else {
				rows = await getBlame(segment.path, undefined, conn);
			}
			blameData = { ...blameData, [segment.key]: rows };
		} catch (e) {
			toasts.error(t('page.ide.combinedBlame'), e instanceof Error ? e.message : undefined);
			blameOpen = { ...blameOpen, [segment.key]: false };
		} finally {
			blameLoading = { ...blameLoading, [segment.key]: false };
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div
		class="flex flex-wrap items-center gap-2 border-b border-border px-3 py-1 text-micro text-muted-foreground"
	>
		<span class="min-w-0 flex-1 truncate">
			{t('page.ide.combinedDiffTitle')}
			{#if segments.length > 0}
				<span class="ml-2 font-mono text-success">+{totals.additions}</span>
				<span class="font-mono text-destructive">−{totals.deletions}</span>
			{/if}
		</span>
		<div class="relative flex items-center">
			<Icon name="search" size="xs" class="pointer-events-none absolute left-2 text-muted-foreground" />
			<Input
				size="sm"
				type="search"
				class="w-44 pl-6"
				placeholder={t('page.ide.combinedSearchPlaceholder')}
				value={query}
				oninput={(event) => (query = (event.currentTarget as HTMLInputElement).value)}
			/>
		</div>
		{#if query.trim()}
			<span class="shrink-0 text-info">{t('page.ide.combinedMatches', { count: matchCount })}</span>
		{/if}
		<IconButton
			icon="chevron-up"
			label={t('page.ide.combinedPrevSegment')}
			compact
			variant="ghost"
			disabled={filtered.length === 0}
			onclick={() => step(-1)}
		/>
		<IconButton
			icon="chevron-down"
			label={t('page.ide.combinedNextSegment')}
			compact
			variant="ghost"
			disabled={filtered.length === 0}
			onclick={() => step(1)}
		/>
		<Button size="sm" variant="ghost" disabled={filtered.length === 0} onclick={toggleAll}>
			{collapsed.size === filtered.length && filtered.length > 0
				? t('page.ide.combinedExpandAll')
				: t('page.ide.combinedCollapseAll')}
		</Button>
		{#if onOpenInGit}
			<Button size="sm" variant="ghost" onclick={onOpenInGit}>
				{t('page.ide.openInGit')}
			</Button>
		{/if}
	</div>

	<div class="min-h-0 flex-1 overflow-y-auto p-2">
		{#if loading}
			<p class="p-4 text-caption text-muted-foreground">{t('common.loading')}</p>
		{:else if error}
			<div class="space-y-2 p-4">
				<p class="text-body text-destructive">{error}</p>
				<Button size="sm" variant="outline" onclick={() => void load()}>{t('common.retry')}</Button>
			</div>
		{:else if segments.length === 0}
			<p class="p-4 text-center text-caption text-muted-foreground">
				{t('page.ide.combinedNoChanges')}
			</p>
		{:else if filtered.length === 0}
			<p class="p-4 text-center text-caption text-muted-foreground">
				{t('page.ide.combinedNoMatches')}
			</p>
		{:else}
			<div class="space-y-2">
				{#each filtered as segment (segment.key)}
					{@const blocks = segmentHunks(segment)}
					<section
						bind:this={segmentEls[segment.key]}
						class="overflow-hidden rounded-md border {activeKey === segment.key
							? 'border-primary/60'
							: 'border-border'}"
						onclick={() => selectSegment(segment.key)}
					>
						<div class="flex items-center gap-2 border-b border-border bg-muted/30 px-2 py-1">
							<button
								type="button"
								class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 text-left"
								aria-expanded={!collapsed.has(segment.key)}
								onclick={(event) => {
									event.stopPropagation();
									toggleSegment(segment.key);
								}}
							>
								<Icon
									name={collapsed.has(segment.key) ? 'chevron-right' : 'chevron-down'}
									size="xs"
									class="shrink-0 text-muted-foreground"
								/>
								<span class="shrink-0 rounded bg-muted px-1 text-micro text-muted-foreground">
									{originLabel(segment)}
								</span>
								<span class="min-w-0 truncate font-mono text-caption" title={segment.path}>
									{segment.path}
								</span>
							</button>
							<span class="shrink-0 font-mono text-micro text-success">+{segment.file.additions}</span>
							<span class="shrink-0 font-mono text-micro text-destructive"
								>−{segment.file.deletions}</span
							>
							{#if canStageSegment(segment)}
								<Button
									size="sm"
									variant="ghost"
									disabled={busy}
									onclick={(event) => {
										event.stopPropagation();
										void stageSegment(segment);
									}}
								>
									{segment.origin === 'staged' ? t('page.ide.unstage') : t('page.ide.stage')}
								</Button>
							{/if}
							<Button
								size="sm"
								variant="ghost"
								disabled={blameLoading[segment.key]}
								onclick={(event) => {
									event.stopPropagation();
									void toggleBlame(segment);
								}}
							>
								{blameOpen[segment.key] ? t('page.ide.combinedHideBlame') : t('page.ide.combinedBlame')}
							</Button>
						</div>
						{#if !collapsed.has(segment.key)}
							{#if blameOpen[segment.key]}
								<div class="max-h-48 overflow-y-auto border-b border-border bg-muted/20 p-1">
									{#if blameLoading[segment.key]}
										<p class="p-2 text-micro text-muted-foreground">{t('common.loading')}</p>
									{:else if (blameData[segment.key] ?? []).length === 0}
										<p class="p-2 text-micro text-muted-foreground">{t('page.ide.combinedBlameEmpty')}</p>
									{:else}
										{#each blameData[segment.key] ?? [] as entry (entry.lineNo)}
											<div class="flex gap-2 px-1 py-0.5 text-micro">
												<span class="w-10 shrink-0 text-right font-mono text-muted-foreground"
													>{entry.lineNo}</span
												>
												<span class="w-48 shrink-0 truncate text-muted-foreground"
													>{blameLabel(entry, t('page.ide.inlineBlameUncommitted'))}</span
												>
												<span class="min-w-0 flex-1 truncate font-mono">{entry.content}</span>
											</div>
										{/each}
									{/if}
								</div>
							{/if}
							{#if segment.file.binary}
								<p class="p-3 text-caption text-muted-foreground">{t('page.ide.binaryTitle')}</p>
							{:else if blocks.length === 0}
								<p class="p-3 text-caption text-muted-foreground">{t('page.ide.diffEmpty')}</p>
							{:else}
								{#each blocks as block (block.hunkIndex)}
									<div class="flex items-center gap-2 border-b border-border bg-muted/50 px-2 py-0.5">
										<span class="min-w-0 flex-1 truncate font-mono text-micro text-muted-foreground"
											>{block.header}</span
										>
										{#if canStageSegment(segment)}
											<Button
												size="sm"
												variant="ghost"
												disabled={busy}
												onclick={(event) => {
													event.stopPropagation();
													void stageHunk(segment, block.hunkIndex);
												}}
											>
												{segment.origin === 'staged'
													? t('page.ide.unstageHunk')
													: t('page.ide.stageHunk')}
											</Button>
										{/if}
										{#if canDiscardSegment(segment)}
											<Button
												size="sm"
												variant="ghost"
												disabled={busy}
												onclick={(event) => {
													event.stopPropagation();
													pendingDiscard = { segment, hunkIndex: block.hunkIndex };
												}}
											>
												{t('page.ide.discardHunk')}
											</Button>
										{/if}
									</div>
									{#each block.rows as row (row.index)}
										{@const matched = lineMatches(row.line.text, query)}
										<div
											class="flex whitespace-pre-wrap px-2 font-mono text-micro {row.line.type === 'add'
												? 'bg-success/10 text-success'
												: row.line.type === 'del'
													? 'bg-destructive/10 text-destructive'
													: 'text-foreground'} {matched ? 'ring-1 ring-warning' : ''}"
										>
											<span class="w-4 shrink-0 text-muted-foreground"
												>{row.line.type === 'add' ? '+' : row.line.type === 'del' ? '-' : ' '}</span
											>
											<span class="min-w-0 flex-1">{row.line.text}</span>
										</div>
									{/each}
								{/each}
								{#if segment.file.truncated}
									<p class="border-t border-border px-2 py-1 text-micro text-warning">
										{t('page.ide.combinedTruncated')}
									</p>
								{/if}
							{/if}
						{/if}
					</section>
				{/each}
			</div>
		{/if}
	</div>
</div>

<Dialog
	open={pendingDiscard !== null}
	title={t('page.ide.combinedDiscardHunkTitle')}
	description={t('page.ide.combinedDiscardHunkDesc', { path: pendingDiscard?.segment.path ?? '' })}
	onclose={() => (pendingDiscard = null)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (pendingDiscard = null)}>
			{t('common.cancel')}
		</Button>
		<Button size="sm" variant="destructive" disabled={busy} onclick={() => void confirmDiscard()}>
			{t('page.ide.discardHunk')}
		</Button>
	{/snippet}
</Dialog>
