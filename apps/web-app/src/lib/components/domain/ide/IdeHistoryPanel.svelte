<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Segmented from '#lib/ui/components/Segmented.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import ResizeHandle from '#lib/components/layout/ResizeHandle.svelte';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import { fileRowClass, markerClass } from '#lib/git/tone';
	import type {
		BranchEntry,
		CommitEntry,
		CommitFileEntry,
		GitFile,
	} from '#lib/services/git';
	import { EMPTY_TREE_SHA, type DiffTarget } from '#lib/ide/diff-tabs';
	import { isConflictedFile, isUntrackedFile } from '#lib/utils/git-badges';
	import { t } from '#lib/i18n';

	interface Props {
		onViewFileDiff: (target: DiffTarget) => void;
		onOpenInGit: () => void;
	}

	let { onViewFileDiff, onOpenInGit }: Props = $props();

	/** Panel-local validation failures; action failures come from the channel. */
	let actionError = $state<string | null>(null);
	let expandedCommit = $state<string | null>(null);
	let filesLoading = $state(false);
	let branchOpen = $state(false);
	let checkoutTarget = $state<CommitEntry | null>(null);
	let resetTarget = $state<CommitEntry | null>(null);
	let resetMode = $state<'reset.soft' | 'reset.mixed' | 'reset.hard'>('reset.soft');

	const RESET_MODES = [
		{ id: 'reset.soft', label: t('page.ide.resetSoft') },
		{ id: 'reset.mixed', label: t('page.ide.resetMixed') },
		{ id: 'reset.hard', label: t('page.ide.resetHard') },
	];
	let resetConfirmInput = $state('');
	let discardTarget = $state<GitFile | null>(null);
	let changesOpen = $state(true);
	let commitsOpen = $state(true);
	let conflictedOpen = $state(true);
	let stagedOpen = $state(true);
	let unstagedOpen = $state(true);
	let commitMessage = $state('');

	const COMMIT_FILE_CAP = 50;
	const CHANGES_PAGE = 30;

	/** History follows the active tab's workspace, falling back to main. */
	const panelConn = $derived(ide.active()?.conn ?? ide.mainDir());
	const shard = $derived(ide.gitShard(panelConn));
	const meta = $derived(shard?.meta ?? null);
	const changes = $derived(shard?.files ?? []);
	const branches: BranchEntry[] = $derived(shard?.history.branches ?? []);
	const commits: CommitEntry[] = $derived(shard?.history.commits ?? []);
	const filesByCommit: Record<string, CommitFileEntry[]> = $derived(
		shard?.history.filesByCommit ?? {},
	);
	const hasMore = $derived(shard?.history.hasMore ?? false);
	const loadingMore = $derived(shard?.history.loadingMore ?? false);
	const historyLoaded = $derived(shard?.history.loaded ?? false);
	const loading = $derived(!shard || !shard.loaded);
	const error = $derived(shard && shard.loaded && !shard.meta ? 'No repository' : null);
	const busy = $derived(gitActions.busyFor(panelConn) !== null);
	const displayError = $derived(actionError ?? gitActions.errorFor(panelConn));

	$effect(() => {
		const conn = panelConn;
		// Re-ensure history whenever a core publish or an invalidation moves
		// the shard; the loader itself decides whether a fetch is due.
		void shard?.version;
		void shard?.history.epoch;
		void ide.ensureGitSnapshot(conn);
		void ide.ensureGitHistory(conn);
		void gitActions.ensureRegistry(conn || undefined);
	});

	async function loadMore(): Promise<void> {
		actionError = null;
		const failure = await ide.loadMoreGitCommits(panelConn);
		if (failure) actionError = failure;
	}

	async function toggleCommit(commit: CommitEntry): Promise<void> {
		if (expandedCommit === commit.id) {
			expandedCommit = null;
			return;
		}
		expandedCommit = commit.id;
		if (filesByCommit[commit.id]) return;
		const conn = panelConn;
		filesLoading = true;
		try {
			await ide.gitCommitFiles(conn, commit.id);
		} catch (e) {
			if (expandedCommit === commit.id) {
				actionError = e instanceof Error ? e.message : String(e);
			}
		} finally {
			if (expandedCommit === commit.id && panelConn === conn) filesLoading = false;
		}
	}

	function openChangeDiff(group: 'staged' | 'unstaged' | 'conflicted', file: GitFile): void {
		onViewFileDiff({
			path: file.path,
			base: group === 'staged' ? { kind: 'staged' } : { kind: 'unstaged' },
			conn: panelConn,
		});
	}

	function openCommitDiff(commit: CommitEntry, file: CommitFileEntry): void {
		onViewFileDiff({
			path: file.path,
			base: {
				kind: 'commit',
				commit: commit.id,
				parent: commit.parents[0] ?? EMPTY_TREE_SHA,
			},
			conn: panelConn,
		});
	}

	function hasStaged(file: GitFile): boolean {
		return file.staged !== '' && file.staged !== '.' && file.staged !== '?' && file.staged !== ' ';
	}

	function hasUnstaged(file: GitFile): boolean {
		return file.unstaged !== '' && file.unstaged !== '.' && file.unstaged !== ' ';
	}

	/** Execute one action through the unified channel; success invalidates
	 * the shard and the effect above refetches what the panel renders. */
	async function act(action: string, params: Record<string, string>): Promise<boolean> {
		actionError = null;
		try {
			await gitActions.runGitAction({
				action,
				params,
				directory: panelConn || undefined,
			});
			return true;
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
			return false;
		}
	}

	async function commitStaged(): Promise<void> {
		const message = commitMessage.trim();
		if (busy) return;
		if (message === '') {
			actionError = t('page.ide.commitEmpty');
			return;
		}
		if (stagedChanges.length === 0) {
			actionError = t('page.ide.commitNeedStaged');
			return;
		}
		const ok = await act('commit', { message });
		if (ok) commitMessage = '';
	}

	function stageFile(file: GitFile): void {
		void act('stage.toggle', { path: file.path });
	}

	function stageAll(): void {
		void act('stage.all', {});
	}

	function unstageAll(): void {
		void act('unstage.all', {});
	}

	function openDiscard(file: GitFile): void {
		discardTarget = file;
	}

	function confirmDiscard(): void {
		const target = discardTarget;
		if (!target || busy) return;
		discardTarget = null;
		void act('discard.unstaged', { path: target.path });
	}

	async function openFile(path: string): Promise<void> {
		await ide.openFile(path, true, null, null, panelConn);
	}

	async function switchBranch(name: string): Promise<void> {
		branchOpen = false;
		await act('branch.checkout', { branch: name });
	}

	async function confirmCheckout(): Promise<void> {
		const target = checkoutTarget;
		checkoutTarget = null;
		if (!target) return;
		await act('branch.checkout', { branch: target.id });
	}

	async function confirmReset(): Promise<void> {
		const target = resetTarget;
		if (!target) return;
		// The typed short hash is a user-interface gate only; the channel
		// derives the server confirm token (the full commit id) itself.
		if (resetMode === 'reset.hard' && resetConfirmInput.trim() !== target.shortId) {
			actionError = t('page.ide.resetHardConfirmHint', { sha: target.shortId });
			return;
		}
		resetTarget = null;
		resetConfirmInput = '';
		await act(resetMode, { commit: target.id });
	}

	const isDetached = $derived(meta ? !branches.some((b) => b.current) : false);
	const conflictedChanges = $derived(changes.filter((file) => isConflictedFile(file)));
	const stagedChanges = $derived(
		changes.filter((file) => !isConflictedFile(file) && hasStaged(file)),
	);
	const unstagedChanges = $derived(
		changes.filter((file) => !isConflictedFile(file) && hasUnstaged(file)),
	);

	function formatTime(ts: number): string {
		if (!ts) return '';
		try {
			return new Date(ts * 1000).toLocaleString();
		} catch {
			return '';
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div class="flex items-center gap-1 border-b border-border px-2 py-1.5">
		<span class="min-w-0 flex-1 truncate text-caption font-medium"
			>{t('page.ide.historyTitle')}</span
		>
		{#if meta}
			<span
				class="shrink-0 truncate text-micro text-muted-foreground"
				title={t('page.ide.branchCurrent', { branch: meta.branch || meta.head.slice(0, 7) })}
			>
				{meta.branch || meta.head.slice(0, 7)}
			</span>
		{/if}
		<Button size="sm" variant="ghost" onclick={() => (branchOpen = true)} disabled={busy}>
			{t('page.ide.branchSwitch')}
		</Button>
	</div>

	{#if displayError}
		<p
			class="border-b border-destructive/30 bg-destructive/10 px-2 py-1 text-micro text-destructive"
		>
			{displayError}
		</p>
	{/if}

	{#if !loading && !error}
		<div class="shrink-0 border-b border-border px-2 py-1.5">
			<div class="flex items-center gap-1">
				<Input
					bind:value={commitMessage}
					size="sm"
					placeholder={t('page.ide.commitPlaceholder')}
					aria-label={t('page.ide.commit')}
					disabled={busy}
					class="min-w-0 flex-1"
					onkeydown={(e) => {
						if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') void commitStaged();
					}}
				/>
				<Button
					size="sm"
					variant="default"
					title={t('page.ide.commitStagedHint')}
					disabled={busy || commitMessage.trim() === '' || stagedChanges.length === 0}
					onclick={() => void commitStaged()}
				>
					{t('page.ide.commit')}
				</Button>
			</div>
			{#if changes.length > 0 && stagedChanges.length === 0}
				<p class="px-1 pt-1 text-micro text-muted-foreground">
					{t('page.ide.commitNeedStaged')}
				</p>
			{/if}
		</div>
	{/if}

	<div class="flex min-h-0 flex-1 flex-col">
		{#if loading}
			<p class="px-3 py-4 text-caption text-muted-foreground">{t('common.loading')}</p>
		{:else if error}
			<div class="space-y-2 px-3 py-4">
				<p class="text-caption text-destructive">{error}</p>
				<Button
					size="sm"
					variant="outline"
					onclick={() => {
						void ide.refreshGit(panelConn);
						void ide.ensureGitHistory(panelConn, true);
					}}>{t('common.retry')}</Button
				>
			</div>
		{:else}
			{#if meta && isDetached}
				<div
					class="m-2 shrink-0 rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5 text-micro"
				>
					{t('page.ide.detachedHead', {
						sha: meta.head.slice(0, 7),
						branch: branches[0]?.name ?? 'main',
					})}
				</div>
			{/if}

			{#snippet changeRow(file: GitFile, group: 'staged' | 'unstaged' | 'conflicted')}
				{@const letter = group === 'staged' ? file.staged : file.unstaged}
				<div>
					<div class="group relative flex items-center gap-1 px-2 py-0.5">
						<button
							type="button"
							class="min-w-0 flex-1 cursor-pointer truncate rounded px-1 py-0.5 text-left text-caption hover:bg-[hsl(var(--state-hover))] {fileRowClass(
								file,
							)}"
							title={file.path}
							onclick={() => openChangeDiff(group, file)}
						>
							{file.path}
						</button>
						<span
							class="w-4 shrink-0 text-center font-mono text-micro {markerClass(
								letter,
								group === 'staged' ? 'staged' : 'unstaged',
							)}"
							title={letter}
						>
							{letter}
						</span>
						<div
							class="pointer-events-none absolute inset-y-0 right-7 flex items-center bg-card/95 opacity-0 transition-opacity group-focus-within:pointer-events-auto group-focus-within:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100 max-md:pointer-events-auto max-md:opacity-100"
						>
							{#if group === 'unstaged'}
								<IconButton
									icon="plus"
									label={t('page.ide.stage')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => stageFile(file)}
									class="h-6 w-6 max-md:h-7 max-md:w-7"
								/>
								{#if !isUntrackedFile(file)}
									<IconButton
										icon="undo"
										label={t('page.ide.discardChanges')}
										compact
										iconSize="sm"
										disabled={busy}
										onclick={() => openDiscard(file)}
										class="h-6 w-6 max-md:h-7 max-md:w-7"
									/>
								{/if}
							{:else if group === 'staged'}
								<IconButton
									icon="minus"
									label={t('page.ide.unstage')}
									compact
									iconSize="sm"
									disabled={busy}
									onclick={() => stageFile(file)}
									class="h-6 w-6 max-md:h-7 max-md:w-7"
								/>
							{/if}
							<IconButton
								icon="file"
								label={t('page.ide.menuOpen')}
								compact
								iconSize="sm"
								onclick={() => void openFile(file.path)}
								class="h-6 w-6 max-md:h-7 max-md:w-7"
							/>
						</div>
					</div>
				</div>
			{/snippet}

			{#snippet groupHeader(
				section: string,
				count: number,
				open: boolean,
				onToggle: () => void,
				stageLabel?: string,
				onStage?: () => void,
			)}
				<div class="flex items-center gap-1 px-2 pt-1">
					<button
						type="button"
						class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
						aria-expanded={open}
						aria-label={open
							? t('page.ide.collapseSection', { section })
							: t('page.ide.expandSection', { section })}
						onclick={onToggle}
					>
						<span class="shrink-0 font-mono">{open ? '▾' : '▸'}</span>
						<span class="min-w-0 flex-1 truncate">{section} · {count}</span>
					</button>
					{#if stageLabel && onStage && open && count > 0}
						<Button size="sm" variant="ghost" disabled={busy} onclick={onStage}>
							{stageLabel}
						</Button>
					{/if}
				</div>
			{/snippet}

			{#snippet moreLink(count: number)}
				{#if count > CHANGES_PAGE}
					<button
						type="button"
						class="cursor-pointer px-3 py-0.5 text-left text-micro text-muted-foreground underline"
						onclick={onOpenInGit}
					>
						{t('page.ide.showRemainingChanges', { count: count - CHANGES_PAGE })}
					</button>
				{/if}
			{/snippet}

			<div
				class="flex min-h-0 shrink-0 flex-col border-b border-border {commitsOpen && changesOpen
					? ''
					: 'flex-1'}"
				style={commitsOpen && changesOpen ? `height: ${ide.historyChangesHeight}px` : undefined}
			>
				<section aria-label={t('page.ide.historyChanges')} class="flex min-h-0 flex-1 flex-col">
					<div class="flex items-center gap-1 px-2 pt-2 pb-1">
						<button
							type="button"
							class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
							aria-expanded={changesOpen}
							aria-label={changesOpen
								? t('page.ide.collapseSection', { section: t('page.ide.historyChanges') })
								: t('page.ide.expandSection', { section: t('page.ide.historyChanges') })}
							onclick={() => (changesOpen = !changesOpen)}
						>
							<span class="shrink-0 font-mono">{changesOpen ? '▾' : '▸'}</span>
							<span class="min-w-0 flex-1 truncate">
								{t('page.ide.historyChanges')} · {changes.length}
							</span>
						</button>
						{#if changesOpen && unstagedChanges.length > 0}
							<Button size="sm" variant="ghost" disabled={busy} onclick={stageAll}>
								{t('page.ide.stageAll')}
							</Button>
						{/if}
						{#if changesOpen && stagedChanges.length > 0}
							<Button size="sm" variant="ghost" disabled={busy} onclick={unstageAll}>
								{t('page.ide.unstageAll')}
							</Button>
						{/if}
					</div>
					{#if changesOpen}
						<div class="min-h-0 flex-1 overflow-y-auto pb-1 [scrollbar-gutter:stable]">
							{#if changes.length === 0}
								<p class="px-3 py-1 text-micro text-muted-foreground">—</p>
							{:else}
								{#if conflictedChanges.length > 0}
									{@render groupHeader(
										t('domain.git.conflicted'),
										conflictedChanges.length,
										conflictedOpen,
										() => (conflictedOpen = !conflictedOpen),
									)}
									{#if conflictedOpen}
										{#each conflictedChanges.slice(0, CHANGES_PAGE) as file (file.path)}
											{@render changeRow(file, 'conflicted')}
										{/each}
										{@render moreLink(conflictedChanges.length)}
									{/if}
								{/if}
								{#if stagedChanges.length > 0}
									{@render groupHeader(
										t('domain.git.staged'),
										stagedChanges.length,
										stagedOpen,
										() => (stagedOpen = !stagedOpen),
										t('page.ide.unstageAll'),
										unstageAll,
									)}
									{#if stagedOpen}
										{#each stagedChanges.slice(0, CHANGES_PAGE) as file (file.path)}
											{@render changeRow(file, 'staged')}
										{/each}
										{@render moreLink(stagedChanges.length)}
									{/if}
								{/if}
								{#if unstagedChanges.length > 0}
									{@render groupHeader(
										t('domain.git.unstaged'),
										unstagedChanges.length,
										unstagedOpen,
										() => (unstagedOpen = !unstagedOpen),
										t('page.ide.stageAll'),
										stageAll,
									)}
									{#if unstagedOpen}
										{#each unstagedChanges.slice(0, CHANGES_PAGE) as file (file.path)}
											{@render changeRow(file, 'unstaged')}
										{/each}
										{@render moreLink(unstagedChanges.length)}
									{/if}
								{/if}
							{/if}
						</div>
					{/if}
				</section>
			</div>

			{#if changesOpen && commitsOpen}
				<ResizeHandle
					label={t('page.ide.resizeHistorySplit')}
					axis="y"
					invert
					class="h-2 shrink-0 text-muted-foreground hover:text-foreground"
					pillClass="h-1 w-16 bg-border"
					onResize={(delta) => ide.setHistoryChangesHeight(ide.historyChangesHeight + delta)}
					onReset={() => ide.resetHistoryChangesHeight()}
				/>
			{/if}

			<div class="flex min-h-0 flex-1 flex-col">
				<section
					aria-label={t('page.ide.historyCommits')}
					class="flex min-h-0 flex-1 flex-col pb-3"
				>
					<div class="flex items-center gap-1 px-2 pt-2 pb-1">
						<button
							type="button"
							class="flex min-w-0 flex-1 cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-left text-micro font-medium tracking-wide text-muted-foreground uppercase hover:bg-[hsl(var(--state-hover))]"
							aria-expanded={commitsOpen}
							aria-label={commitsOpen
								? t('page.ide.collapseSection', { section: t('page.ide.historyCommits') })
								: t('page.ide.expandSection', { section: t('page.ide.historyCommits') })}
							onclick={() => (commitsOpen = !commitsOpen)}
						>
							<span class="shrink-0 font-mono">{commitsOpen ? '▾' : '▸'}</span>
							<span class="min-w-0 flex-1 truncate">{t('page.ide.historyCommits')}</span>
						</button>
					</div>
					{#if commitsOpen}
						<div class="min-h-0 flex-1 overflow-y-auto [scrollbar-gutter:stable]">
							{#if !historyLoaded}
								<p class="px-3 py-1 text-micro text-muted-foreground">{t('common.loading')}</p>
							{:else if commits.length === 0}
								<p class="px-3 py-1 text-micro text-muted-foreground">
									{t('page.ide.historyEmpty')}
								</p>
							{:else}
								{#each commits as commit (commit.id)}
									{@const isHead = meta?.head === commit.id}
									{@const isOpen = expandedCommit === commit.id}
									<div class="mx-1 rounded-md {isHead ? 'bg-primary/10' : ''}">
										<button
											type="button"
											class="flex w-full items-baseline gap-1.5 rounded-md px-2 py-1 text-left hover:bg-[hsl(var(--state-hover))]"
											aria-expanded={isOpen}
											onclick={() => void toggleCommit(commit)}
										>
											<span class="shrink-0 font-mono text-micro text-muted-foreground"
												>{commit.shortId}</span
											>
											<span class="min-w-0 flex-1 truncate text-caption">{commit.subject}</span>
										</button>
										<p class="truncate px-2 pb-1 text-micro text-muted-foreground">
											{commit.author} · {formatTime(commit.authorTimestamp)}
										</p>
										{#if isOpen}
											<div class="px-2 pb-1">
												{#if filesLoading && !filesByCommit[commit.id]}
													<p class="py-1 text-micro text-muted-foreground">{t('common.loading')}</p>
												{:else}
													{@const files = filesByCommit[commit.id] ?? []}
													{#each files.slice(0, COMMIT_FILE_CAP) as file (file.path)}
														<div>
															<div class="flex items-center gap-1">
																<button
																	type="button"
																	class="min-w-0 flex-1 cursor-pointer truncate rounded px-1 py-0.5 text-left text-micro hover:bg-[hsl(var(--state-hover))]"
																	title={file.path}
																	onclick={() => openCommitDiff(commit, file)}
																>
																	{file.path}
																</button>
																<span
																	class="shrink-0 rounded bg-muted px-1 text-micro text-muted-foreground"
																>
																	{file.status}
																</span>
															</div>
														</div>
													{/each}
													{#if files.length > COMMIT_FILE_CAP}
														<button
															type="button"
															class="cursor-pointer px-1 py-0.5 text-micro text-muted-foreground underline"
															onclick={onOpenInGit}
														>
															{t('page.ide.historyViewAll')}
														</button>
													{/if}
												{/if}
												<div class="flex flex-wrap gap-1 pt-1">
													<Button
														size="sm"
														variant="ghost"
														onclick={() => (checkoutTarget = commit)}
													>
														{t('page.ide.checkoutCommit')}
													</Button>
													<Button
														size="sm"
														variant="ghost"
														onclick={() => {
															resetTarget = commit;
															resetMode = 'reset.soft';
															resetConfirmInput = '';
														}}
													>
														{t('page.ide.resetToHere')}
													</Button>
												</div>
											</div>
										{/if}
									</div>
								{/each}
								{#if hasMore}
									<div class="px-3 pt-1">
										<Button
											size="sm"
											variant="outline"
											onclick={() => void loadMore()}
											disabled={loadingMore}
										>
											{loadingMore ? t('common.loading') : t('page.ide.loadMore')}
										</Button>
									</div>
								{/if}
							{/if}
						</div>
					{/if}
				</section>
			</div>
		{/if}
	</div>
</div>

<Dialog open={branchOpen} title={t('page.ide.branchSwitch')} onclose={() => (branchOpen = false)}>
	<div class="max-h-72 overflow-y-auto p-1">
		{#each branches as branch (branch.name)}
			<button
				type="button"
				class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-body hover:bg-[hsl(var(--state-hover))]"
				onclick={() => void switchBranch(branch.name)}
			>
				<span class="min-w-0 flex-1 truncate">{branch.name}</span>
				{#if branch.current}
					<span class="shrink-0 text-micro text-muted-foreground">●</span>
				{/if}
			</button>
		{/each}
		{#if branches.length === 0}
			<p class="px-2 py-4 text-center text-caption text-muted-foreground">
				{t('page.ide.historyEmpty')}
			</p>
		{/if}
	</div>
</Dialog>

<Dialog
	open={discardTarget !== null}
	title={t('page.ide.discardUnstagedTitle')}
	description={discardTarget
		? t('page.ide.discardUnstagedDesc', { path: discardTarget.path })
		: undefined}
	onclose={() => {
		discardTarget = null;
	}}
>
	<div class="space-y-2 p-4">
		<div class="flex justify-end gap-2 pt-1">
			<Button
				size="sm"
				variant="ghost"
				onclick={() => {
					discardTarget = null;
				}}
			>
				{t('common.cancel')}
			</Button>
			<Button
				size="sm"
				variant="default"
				disabled={busy || !discardTarget}
				onclick={confirmDiscard}
			>
				{t('page.ide.discardChanges')}
			</Button>
		</div>
	</div>
</Dialog>

<Dialog
	open={checkoutTarget !== null}
	title={t('page.ide.checkoutCommit')}
	description={checkoutTarget
		? t('page.ide.checkoutDetachedDesc', { sha: checkoutTarget.shortId })
		: undefined}
	onclose={() => (checkoutTarget = null)}
>
	<div class="flex justify-end gap-2 p-4">
		<Button size="sm" variant="ghost" onclick={() => (checkoutTarget = null)}
			>{t('common.cancel')}</Button
		>
		<Button size="sm" variant="default" onclick={() => void confirmCheckout()}>
			{t('page.ide.checkoutCommit')}
		</Button>
	</div>
</Dialog>

<Dialog
	open={resetTarget !== null}
	title={t('page.ide.resetToHere')}
	description={resetTarget ? `${resetTarget.shortId} · ${resetTarget.subject}` : undefined}
	onclose={() => (resetTarget = null)}
>
	<div class="space-y-2 p-4">
		<p class="text-caption text-muted-foreground">{t('page.ide.resetMode')}</p>
		<Segmented items={RESET_MODES} bind:value={resetMode} size="sm" class="border-b-0" />
		{#if resetMode === 'reset.hard' && resetTarget}
			<p class="text-caption text-destructive">
				{t('page.ide.resetHardConfirmHint', { sha: resetTarget.shortId })}
			</p>
			<Input
				bind:value={resetConfirmInput}
				placeholder={resetTarget.shortId}
				aria-label={t('page.ide.resetHardConfirmHint', { sha: resetTarget.shortId })}
			/>
		{/if}
		<div class="flex justify-end gap-2 pt-1">
			<Button size="sm" variant="ghost" onclick={() => (resetTarget = null)}
				>{t('common.cancel')}</Button
			>
			<Button size="sm" variant="default" onclick={() => void confirmReset()}>
				{t('page.ide.resetToHere')}
			</Button>
		</div>
	</div>
</Dialog>
