<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import TuiPanel from '#lib/ui/components/TuiPanel.svelte';
	import BoardListPanel, { type BoardRow } from '#lib/components/domain/git/BoardListPanel.svelte';
	import type { GitWorkbench, PanelId } from '#lib/git/workbench.svelte';
	import { PANELS, PANEL_GROUPS, groupForPanel } from '#lib/git/workbench.svelte';
	import { assignGraphLanes } from '#lib/git/graph';
	import {
		branchRowClass,
		commitRowClass,
		fileRowClass,
		markerClass,
		stashRowClass,
	} from '#lib/git/tone';
	import { t } from '#lib/i18n';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();

	function commitBadgeText(commit: (typeof workbench.commits)[number]): string | undefined {
		const parts: string[] = [];
		if (commit.refs.head) {
			parts.push(commit.refs.headBranch ? `HEAD -> ${commit.refs.headBranch}` : 'HEAD');
		}
		for (const branch of commit.refs.localBranches) {
			if (branch !== commit.refs.headBranch) parts.push(branch);
		}
		parts.push(...commit.refs.remoteBranches);
		for (const tag of commit.refs.tags) parts.push(`tag: ${tag}`);
		return parts.length > 0 ? parts.join(' ') : undefined;
	}

	let fileRows = $derived<BoardRow[]>(
		workbench.fileTreeRows.map((row) => {
			if (row.isDir) {
				const collapsed = workbench.collapsedDirs.includes(row.path);
				const name = row.path.includes('/')
					? row.path.slice(row.path.lastIndexOf('/') + 1)
					: row.path;
				return {
					id: row.id,
					label: `${collapsed ? '\u25b8' : '\u25be'} ${name}`,
					depth: row.depth,
					labelClass: 'text-muted-foreground',
				};
			}
			const file = workbench.files.find((entry) => entry.path === row.path);
			return {
				id: row.id,
				label: row.path.includes('/') ? row.path.slice(row.path.lastIndexOf('/') + 1) : row.path,
				depth: row.depth,
				labelClass: file ? fileRowClass(file) : undefined,
				detail: file?.renamedFrom ? `\u2192 ${file.renamedFrom}` : undefined,
				markers: file
					? [
							{ text: file.staged, class: markerClass(file.staged, 'staged') },
							{ text: file.unstaged, class: markerClass(file.unstaged, 'unstaged') },
						]
					: undefined,
			};
		}),
	);
	let conflictRows = $derived<BoardRow[]>(
		workbench.visibleConflicts.map((file) => ({
			id: file.path,
			label: file.path,
			labelClass: fileRowClass(file),
			markers: [{ text: '!!', class: 'text-destructive' }],
		})),
	);
	let worktreeRows = $derived<BoardRow[]>(
		workbench.visibleWorktrees.map((entry) => ({
			id: entry.path,
			label: entry.path,
			detail: `${entry.branch || '(detached)'}${entry.bare ? ' · bare' : ''}`,
		})),
	);
	let submoduleRows = $derived<BoardRow[]>(
		workbench.visibleSubmodules.map((entry) => ({
			id: entry.path,
			label: entry.path,
			detail: entry.commit,
		})),
	);
	let branchRows = $derived<BoardRow[]>(
		workbench.visibleBranches.map((branch) => ({
			id: branch.name,
			label: branch.name,
			labelClass: branchRowClass(branch),
			markers: [{ text: branch.current ? '*' : ' ' }],
			badge: branch.upstream ? `+${branch.ahead}/-${branch.behind}` : undefined,
		})),
	);
	let remoteRows = $derived<BoardRow[]>(
		workbench.visibleRemotes.map((remote) => ({
			id: remote.name,
			label: remote.name,
			detail: remote.url,
		})),
	);
	let remoteBranchRows = $derived<BoardRow[]>(
		workbench.visibleRemoteBranches.map((entry) => ({
			id: entry.name,
			label: entry.name,
			detail: entry.branch,
		})),
	);
	let tagRows = $derived<BoardRow[]>(
		workbench.visibleTags.map((tag) => ({
			id: tag.name,
			label: tag.name,
			detail: tag.commit,
		})),
	);
	let commitRows = $derived<BoardRow[]>(
		workbench.visibleCommits.map((commit) => ({
			id: commit.id,
			label: commit.subject,
			labelClass: commitRowClass(commit),
			markers: [{ text: commit.shortId, class: 'text-info' }],
			badge: commitBadgeText(commit),
		})),
	);
	let reflogRows = $derived<BoardRow[]>(
		workbench.visibleReflogs.map((entry) => ({
			id: entry.selector,
			label: entry.message,
			markers: [{ text: entry.shortId, class: 'text-info' }],
			detail: entry.selector,
		})),
	);
	let stashRows = $derived<BoardRow[]>(
		workbench.visibleStash.map((entry) => ({
			id: entry.name,
			label: entry.message,
			labelClass: stashRowClass(),
			markers: [{ text: entry.name }],
		})),
	);

	let lanes = $derived(
		assignGraphLanes(
			workbench.commits.map((commit) => ({ id: commit.id, parents: commit.parents ?? [] })),
		).rows,
	);
	let laneById = $derived(new Map(lanes.map((row) => [row.id, row] as const)));

	function panelLabel(id: PanelId): string {
		return PANELS.find((entry) => entry.id === id)?.label ?? id;
	}

	/** One visible panel per group; the active panel wins, otherwise the group head shows. */
	function shownPanel(groupId: string): PanelId {
		const group = PANEL_GROUPS.find((entry) => entry.id === groupId);
		if (!group) return workbench.panel;
		return group.panels.includes(workbench.panel) ? workbench.panel : group.panels[0];
	}

	function boardVisibility(panel: PanelId): string {
		return shownPanel(groupForPanel(panel).id) === panel ? '' : 'hidden';
	}

	const tabClass =
		'rounded-md px-1.5 py-0.5 font-mono text-micro max-lg:min-h-8 max-lg:px-2 max-lg:text-small';
</script>

<div id="git-board" tabindex="-1" class="flex flex-col gap-2 pt-2">
	<div class={boardVisibility('status')}>
		<TuiPanel title={t('domain.git.panelStatus')} focused={workbench.panel === 'status'}>
			{#if workbench.status}
				<ul class="mt-1 font-mono text-micro">
					<li class="flex justify-between px-1 py-0.5">
						<span class="text-muted-foreground">{t('domain.git.staged')}</span><span
							class="text-success">{workbench.status.staged}</span
						>
					</li>
					<li class="flex justify-between px-1 py-0.5">
						<span class="text-muted-foreground">{t('domain.git.unstaged')}</span><span
							class="text-warning">{workbench.status.unstaged}</span
						>
					</li>
					<li class="flex justify-between px-1 py-0.5">
						<span class="text-muted-foreground">{t('domain.git.untracked')}</span><span
							>{workbench.status.untracked}</span
						>
					</li>
					<li class="flex justify-between px-1 py-0.5">
						<span class="text-muted-foreground">{t('domain.git.conflicted')}</span>
						<span class={workbench.status.conflicted > 0 ? 'font-semibold text-destructive' : ''}
							>{workbench.status.conflicted}</span
						>
					</li>
				</ul>
			{/if}
		</TuiPanel>
	</div>

	<div
		role="tablist"
		aria-label={t('domain.git.workspacePanels')}
		class="flex flex-wrap gap-1 px-1"
	>
		{#each PANEL_GROUPS.find((entry) => entry.id === 'workspace')?.panels ?? [] as id (id)}
			<button
				type="button"
				role="tab"
				onclick={() => (workbench.panel = id)}
				aria-selected={workbench.panel === id}
				class="{tabClass} {workbench.panel === id
					? 'bg-[hsl(var(--state-selected))] font-semibold text-foreground'
					: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			>
				{panelLabel(id)}
			</button>
		{/each}
	</div>
	<div class={boardVisibility('files')} onfocusin={() => (workbench.panel = 'files')}>
		<BoardListPanel
			{workbench}
			panel="files"
			title={t('domain.git.panelFiles')}
			rows={fileRows}
			selectedId={workbench.selectedIdFor('files')}
			emptyText={t('domain.git.noFilesMatch')}
			filterId="git-filter-files"
			bind:filterValue={workbench.filters.files}
		>
			{#snippet footer()}
				{#if workbench.status}
					<span>
						{t('domain.git.staged')}: {workbench.status.staged} · {t('domain.git.unstaged')}:
						{workbench.status.unstaged} · {t('domain.git.untracked')}: {workbench.status.untracked}
						· {t('domain.git.conflicted')}: {workbench.status.conflicted}
					</span>
				{/if}
				{#if workbench.filters.files.trim() !== '' && fileRows.length > 0}
					<div class="mt-1 px-1">
						<Button variant="ghost" size="sm" onclick={() => void workbench.stageVisibleFiles()}
							>{t('domain.git.stageVisible')} ({fileRows.length})</Button
						>
					</div>
				{/if}
			{/snippet}
		</BoardListPanel>
	</div>

	<div class={boardVisibility('conflicts')} onfocusin={() => (workbench.panel = 'conflicts')}>
		<BoardListPanel
			{workbench}
			panel="conflicts"
			title={t('domain.git.panelConflicts')}
			rows={conflictRows}
			selectedId={workbench.selectedIdFor('conflicts')}
			emptyText={t('domain.git.noConflicted')}
			filterId="git-filter-conflicts"
			bind:filterValue={workbench.filters.conflicts}
		/>
	</div>

	<div class={boardVisibility('worktrees')} onfocusin={() => (workbench.panel = 'worktrees')}>
		<BoardListPanel
			{workbench}
			panel="worktrees"
			title={t('domain.git.panelWorktrees')}
			rows={worktreeRows}
			selectedId={workbench.selectedIdFor('worktrees')}
			emptyText={t('domain.git.noWorktreesMatch')}
			filterId="git-filter-worktrees"
			bind:filterValue={workbench.filters.worktrees}
		/>
	</div>

	<div class={boardVisibility('submodules')} onfocusin={() => (workbench.panel = 'submodules')}>
		<BoardListPanel
			{workbench}
			panel="submodules"
			title={t('domain.git.panelSubmodules')}
			rows={submoduleRows}
			selectedId={workbench.selectedIdFor('submodules')}
			emptyText={t('domain.git.noSubmodulesMatch')}
			filterId="git-filter-submodules"
			bind:filterValue={workbench.filters.submodules}
		/>
	</div>

	<div
		role="tablist"
		aria-label={t('domain.git.referencePanels')}
		class="flex flex-wrap gap-1 px-1"
	>
		{#each PANEL_GROUPS.find((entry) => entry.id === 'refs')?.panels ?? [] as id (id)}
			<button
				type="button"
				role="tab"
				onclick={() => (workbench.panel = id)}
				aria-selected={workbench.panel === id}
				class="{tabClass} {workbench.panel === id
					? 'bg-[hsl(var(--state-selected))] font-semibold text-foreground'
					: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			>
				{panelLabel(id)}
			</button>
		{/each}
	</div>
	<div class={boardVisibility('branches')} onfocusin={() => (workbench.panel = 'branches')}>
		<BoardListPanel
			{workbench}
			panel="branches"
			title={t('domain.git.panelBranches')}
			rows={branchRows}
			selectedId={workbench.selectedIdFor('branches')}
			emptyText={t('domain.git.noBranchesMatch')}
			filterId="git-filter-branches"
			bind:filterValue={workbench.filters.branches}
		/>
	</div>

	<div
		class={boardVisibility('remoteBranches')}
		onfocusin={() => (workbench.panel = 'remoteBranches')}
	>
		<BoardListPanel
			{workbench}
			panel="remoteBranches"
			title={t('domain.git.panelRemoteBranches')}
			rows={remoteBranchRows}
			selectedId={workbench.selectedIdFor('remoteBranches')}
			emptyText={t('domain.git.noRemoteBranchesMatch')}
			filterId="git-filter-remoteBranches"
			bind:filterValue={workbench.filters.remoteBranches}
		/>
	</div>

	<div class={boardVisibility('remotes')} onfocusin={() => (workbench.panel = 'remotes')}>
		<BoardListPanel
			{workbench}
			panel="remotes"
			title={t('domain.git.remotes')}
			rows={remoteRows}
			selectedId={workbench.selectedIdFor('remotes')}
			emptyText={t('domain.git.noRemotesMatch')}
			filterId="git-filter-remotes"
			bind:filterValue={workbench.filters.remotes}
		/>
	</div>

	<div class={boardVisibility('tags')} onfocusin={() => (workbench.panel = 'tags')}>
		<BoardListPanel
			{workbench}
			panel="tags"
			title={t('domain.git.tags')}
			rows={tagRows}
			selectedId={workbench.selectedIdFor('tags')}
			emptyText={t('domain.git.noTagsMatch')}
			filterId="git-filter-tags"
			bind:filterValue={workbench.filters.tags}
		/>
	</div>

	<div role="tablist" aria-label={t('domain.git.historyPanels')} class="flex flex-wrap gap-1 px-1">
		{#each PANEL_GROUPS.find((entry) => entry.id === 'history')?.panels ?? [] as id (id)}
			<button
				type="button"
				role="tab"
				onclick={() => (workbench.panel = id)}
				aria-selected={workbench.panel === id}
				class="{tabClass} {workbench.panel === id
					? 'bg-[hsl(var(--state-selected))] font-semibold text-foreground'
					: 'text-muted-foreground hover:bg-[hsl(var(--state-hover))]'}"
			>
				{panelLabel(id)}
			</button>
		{/each}
	</div>
	<div class={boardVisibility('commits')} onfocusin={() => (workbench.panel = 'commits')}>
		<BoardListPanel
			{workbench}
			panel="commits"
			title={t('domain.git.panelCommits')}
			rows={commitRows}
			selectedId={workbench.selectedIdFor('commits')}
			emptyText={t('domain.git.noCommitsMatch')}
			filterId="git-filter-commits"
			bind:filterValue={workbench.filters.commits}
		>
			{#snippet leading(row)}
				{@const lane = laneById.get(row.id)}
				{#if lane}
					<span class="flex shrink-0 items-stretch self-stretch" aria-hidden="true">
						{#each lane.active as active, laneIndex (laneIndex)}
							<span class="relative w-2.5">
								{#if active}
									<span class="absolute top-0 bottom-0 left-1/2 w-px bg-muted-foreground/60"></span>
								{/if}
								{#if laneIndex === lane.lane}
									<span
										class="absolute top-1/2 left-1/2 h-1.5 w-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-info"
									></span>
								{/if}
							</span>
						{/each}
					</span>
				{/if}
			{/snippet}
			{#snippet footer()}
				{#if workbench.commitsHasMore}
					<div class="mt-1 px-1">
						<Button
							variant="ghost"
							size="sm"
							disabled={workbench.commitsLoading}
							onclick={() => void workbench.loadMoreCommits()}
						>
							{workbench.commitsLoading
								? t('common.loading')
								: t('domain.git.showMoreCommits', {
										shown: workbench.commits.length,
									})}
						</Button>
					</div>
				{/if}
				<p class="mt-1 px-1 font-mono text-micro text-muted-foreground/70">
					{t('domain.git.graphLocal')}
				</p>
				<p class="px-1 font-mono text-micro text-muted-foreground/70">
					{t('domain.git.graphApprox')}
				</p>
			{/snippet}
		</BoardListPanel>
	</div>

	<div class={boardVisibility('reflog')} onfocusin={() => (workbench.panel = 'reflog')}>
		<BoardListPanel
			{workbench}
			panel="reflog"
			title={t('domain.git.panelReflog')}
			rows={reflogRows}
			selectedId={workbench.selectedIdFor('reflog')}
			emptyText={t('domain.git.noReflogsMatch')}
			filterId="git-filter-reflog"
			bind:filterValue={workbench.filters.reflog}
		/>
	</div>

	<div class={boardVisibility('stash')} onfocusin={() => (workbench.panel = 'stash')}>
		<BoardListPanel
			{workbench}
			panel="stash"
			title={t('domain.git.panelStash')}
			rows={stashRows}
			selectedId={workbench.selectedIdFor('stash')}
			emptyText={t('domain.git.noStashMatch')}
			filterId="git-filter-stash"
			bind:filterValue={workbench.filters.stash}
		/>
	</div>
</div>
