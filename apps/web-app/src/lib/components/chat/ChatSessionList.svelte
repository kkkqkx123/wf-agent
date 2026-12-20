<script lang="ts">
	import { page } from '$app/state';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { sessions } from '#lib/stores/sessions.svelte';
	import { sessionDirectory } from '#lib/chat/session-directory';
	import { resolveDirectory, shortWorkspaceName } from '#lib/api/client';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		/** Selection hook for embedded uses (mobile session sheet); defaults
		 * to the rail's address-bar navigation. */
		onselect?: (id: string) => void;
	}

	let { onselect }: Props = $props();

	const selectedId = $derived(page.url.searchParams.get('id'));
	const all = $derived(sessions.allSessions);
	function dirBadge(id: string): { short: string; full: string } | null {
		const dir = sessionDirectory(id);
		if (!dir || dir === mainDir) return null;
		return { short: shortWorkspaceName(dir) || dir, full: dir };
	}

	const mainDir = $derived.by(() => {
		try {
			return resolveDirectory() ?? '';
		} catch {
			return '';
		}
	});
	const starred = $derived(sessions.starred);
	const recent = $derived(sessions.recent.filter((item) => !sessions.isStarred(item.id)));

	const starredIds = $derived(sessions.starredIds);
	const recentIds = $derived(new Set(recent.map((item) => item.id)));
	// Each session appears once: starred and recent win, the remainder stays
	// under all sessions instead of rendering twice.
	const mainAll = $derived(
		all.filter((item) => !starredIds.includes(item.id) && !recentIds.has(item.id)),
	);

	let query = $state('');
	let searchBox: HTMLInputElement | null = $state(null);

	const filtered = $derived.by(() => {
		const term = query.trim().toLowerCase();
		if (!term) return null;
		return all.filter((item) =>
			[sessions.label(item.id), item.id].join(' ').toLowerCase().includes(term),
		);
	});

	/** Open one session: the rail navigates through the store, an embedded
	 * list hands the id to its host (the mobile sheet). */
	function openSession(id: string): void {
		if (onselect) {
			onselect(id);
			return;
		}
		void sessions.open(id);
	}
</script>

<div class="flex min-h-0 flex-1 flex-col">
	<div class="shrink-0 border-b border-border p-2">
		<div class="relative flex items-center gap-1.5">
			<Icon
				name="search"
				size="sm"
				class="pointer-events-none absolute left-2 shrink-0 text-muted-foreground"
			/>
			<Input
				bind:element={searchBox}
				bind:value={query}
				size="sm"
				placeholder={t('chat.sessionRail.searchPlaceholder')}
				aria-label={t('chat.sessionRail.searchPlaceholder')}
				class="pr-7 pl-7"
			/>
			{#if query}
				<button
					type="button"
					aria-label={t('chat.sessionRail.searchPlaceholder')}
					class="shrink-0 text-muted-foreground hover:text-foreground"
					onclick={() => {
						query = '';
						searchBox?.focus();
					}}
				>
					<Icon name="x" size="xs" />
				</button>
			{/if}
		</div>
	</div>
	<div class="min-h-0 flex-1 overflow-y-auto p-2 select-none">
	{#snippet sessionRow(item: (typeof all)[number], showStar: boolean)}
		<li>
			<button
				type="button"
				aria-current={selectedId === item.id ? 'page' : undefined}
				aria-label={t('chat.sessionRail.openSession', {
					name: sessions.label(item.id),
				})}
				onclick={() => openSession(item.id)}
				class={cn(
					'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-body transition-colors',
					selectedId === item.id
						? 'bg-[hsl(var(--state-selected))] font-medium'
						: 'hover:bg-[hsl(var(--state-hover))]',
				)}
			>
				<span class="min-w-0 flex-1 truncate">
					{sessions.label(item.id)}
				</span>
				{#if dirBadge(item.id)}
					{@const badge = dirBadge(item.id)}
					<Chip mono class="shrink-0 truncate" title={badge?.full}>{badge?.short}</Chip>
				{/if}
				{#if item.shape === 'tree'}
					<Icon name="git-branch" size="xs" class="shrink-0 text-info" />
				{/if}
				{#if showStar}
					<Icon name="star" size="xs" class="shrink-0 text-warning" />
				{/if}
			</button>
		</li>
	{/snippet}
	{#if filtered !== null}
		{#if filtered.length === 0}
			<p class="px-2 py-4 text-center text-caption text-muted-foreground">
				{t('chat.sessionRail.empty')}
			</p>
		{:else}
			<ul class="space-y-0.5">
				{#each filtered as item (item.id)}
					{@render sessionRow(item, sessions.isStarred(item.id))}
				{/each}
			</ul>
		{/if}
	{:else}
		{#if starred.length > 0}
			<p
				class="px-2 pt-1 pb-1 text-micro font-semibold uppercase tracking-wide text-muted-foreground"
			>
				{t('chat.sessionRail.starred')}
			</p>
			<ul class="mb-2 space-y-0.5">
				{#each starred as item (item.id)}
					{@render sessionRow(item, true)}
				{/each}
			</ul>
		{/if}
		{#if recent.length > 0}
			<p
				class="px-2 pt-1 pb-1 text-micro font-semibold uppercase tracking-wide text-muted-foreground"
			>
				{t('chat.sessionRail.recent')}
			</p>
			<ul class="mb-2 space-y-0.5">
				{#each recent as item (item.id)}
					{@render sessionRow(item, false)}
				{/each}
			</ul>
		{/if}
		<p
			class="px-2 pt-1 pb-1 text-micro font-semibold uppercase tracking-wide text-muted-foreground"
		>
			{t('chat.sessionRail.allSessions')}
		</p>
		{#if mainAll.length === 0}
			{#if all.length === 0}
				<p class="px-2 py-4 text-center text-caption text-muted-foreground">
					{t('chat.sessionRail.empty')}
				</p>
			{/if}
		{:else}
			<ul class="space-y-0.5">
				{#each mainAll as item (item.id)}
					{@render sessionRow(item, false)}
				{/each}
			</ul>
			{#if sessions.list.hasMore}
				<button
					type="button"
					onclick={() => void sessions.list.loadMore()}
					disabled={sessions.list.loading}
					class="mt-1 w-full rounded-md px-2 py-1.5 text-center text-micro text-info hover:underline disabled:opacity-50"
				>
					{sessions.list.loading ? t('common.loading') : t('chat.sessionRail.loadMore')}
				</button>
			{/if}
		{/if}
	{/if}
	</div>
</div>
