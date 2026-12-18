<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { cn } from '#lib/ui/cn';
	import type { MentionCandidate } from '#lib/services/mentions';
	import { mentionClass, mentionIcon } from '#lib/utils/mention-style';
	import {
		MENTION_MODES,
		type MentionMode,
		type MentionSearch,
	} from '#lib/chat/mention-search.svelte';
	import { t, type MessageKey } from '#lib/i18n';

	const MODE_LABELS: Record<MentionMode, MessageKey> = {
		all: 'chat.composer.modeAll',
		'files-and-dirs': 'chat.composer.modeFilesAndDirs',
		files: 'chat.composer.modeFiles',
		directories: 'chat.composer.modeDirs',
		resources: 'chat.composer.modeResources',
	};

	interface Props {
		search: MentionSearch;
		/** Kind chips offered before a term exists. */
		kindHints: readonly string[];
		/** The caret sits behind a `@file:` fragment. */
		fileKind: boolean;
		kind: string;
		term: string;
		onpick: (hit: MentionCandidate) => void;
		onkind: (kind: string) => void;
	}

	let { search, kindHints, fileKind, kind, term, onpick, onkind }: Props = $props();
</script>

<div
	class="mb-2 flex max-h-72 flex-col gap-1 overflow-y-auto"
	role="listbox"
	aria-label={t('chat.composer.mentions')}
>
	<div class="flex flex-wrap gap-1 px-2 pb-1">
		{#each MENTION_MODES as mode (mode)}
			<button
				type="button"
				onclick={() => search.setMode(mode)}
				class={cn(
					'rounded-full border border-border bg-card px-2 py-0.5 text-micro transition-colors hover:bg-[hsl(var(--state-hover))]',
					search.mode === mode && 'bg-[hsl(var(--state-selected))]',
				)}
			>
				{t(MODE_LABELS[mode])}
			</button>
		{/each}
	</div>
	{#each search.grouped as group (group.type)}
		<div class="flex flex-col gap-1">
			<p class="px-2 text-micro font-semibold uppercase text-muted-foreground">
				{group.type}
			</p>
			{#each group.items as hit (`${hit.kind}-${hit.id}`)}
				<button
					type="button"
					aria-current={hit === search.selected ? 'true' : undefined}
					onclick={() => onpick(hit)}
					class={cn(
						'flex flex-col items-start gap-0.5 rounded-md border border-border bg-card px-2 py-1 text-left text-caption transition-colors hover:bg-[hsl(var(--state-hover))]',
						hit === search.selected && 'bg-[hsl(var(--state-selected))]',
					)}
				>
					<span class="flex w-full items-center gap-2">
						<Icon
							name={mentionIcon(hit.kind, hit.id)}
							size="xs"
							class={cn('shrink-0', mentionClass(hit.kind, hit.id))}
						/>
						<span class="min-w-0 flex-1 truncate text-foreground">{hit.label}</span>
						<span class="shrink-0 font-mono text-micro text-info">{hit.kind}</span>
					</span>
					{#if hit.description}
						<span class="w-full truncate text-micro text-muted-foreground">
							{hit.description}
						</span>
					{/if}
					<span class="w-full truncate font-mono text-micro text-muted-foreground">
						{hit.id}
					</span>
				</button>
			{/each}
		</div>
	{/each}
	{#if search.hasMore}
		<button
			type="button"
			onclick={() => search.showMore()}
			class="px-2 text-micro text-info hover:underline"
		>
			{t('chat.composer.showMore', { count: search.filtered.length - search.visible.length })}
		</button>
	{/if}
	{#if search.searching}
		<p class="px-2 text-micro text-muted-foreground">{t('chat.composer.searching')}</p>
	{:else if kindHints.length > 0}
		<div class="flex flex-wrap gap-1.5">
			{#each kindHints as hint (hint)}
				<button
					type="button"
					onclick={() => onkind(hint)}
					class={cn(
						'rounded-full border border-border bg-card px-2.5 py-1 font-mono text-micro transition-colors hover:bg-[hsl(var(--state-hover))]',
						mentionClass(hint),
					)}
				>
					@{hint}
				</button>
			{/each}
		</div>
	{:else if fileKind}
		<p class="px-2 text-micro text-muted-foreground">{t('chat.composer.fileHint')}</p>
	{:else if search.failed}
		<p class="px-2 text-micro text-muted-foreground">
			{t('chat.composer.searchUnavailable')}
		</p>
	{:else if term && search.candidates.length === 0}
		<p class="px-2 text-micro text-muted-foreground">
			{t('chat.composer.noResults', {
				kind: kind || t('chat.composer.matching'),
				term,
			})}
		</p>
	{/if}
</div>
