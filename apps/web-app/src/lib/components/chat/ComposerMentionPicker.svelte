<script lang="ts">
	/**
	 * Mention popup for the composer. The option list is the shared
	 * combobox listbox; the textarea above drives it as a combobox through
	 * `aria-controls` / `aria-activedescendant` (the list id is published on
	 * the shared search state), so keyboard focus never leaves the editor.
	 * Mode chips, hint chips and status lines sit outside the listbox.
	 */
	import Icon from '#lib/ui/icons/Icon.svelte';
	import ComboboxList from '#lib/ui/components/ComboboxList.svelte';
	import ComboboxOption from '#lib/ui/components/ComboboxOption.svelte';
	import { comboboxOptionId } from '#lib/ui/combobox';
	import { cn } from '#lib/ui/cn';
	import type { MentionCandidate } from '#lib/services/mentions';
	import { mentionClass, mentionIcon } from '#lib/utils/mention-style';
	import {
		MENTION_MODES,
		mentionOptionKey,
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

	/** DOM id of the listbox, shared with the textarea's combobox wiring. */
	const listId = $props.id();

	// Publish the list id for the lifetime of the popup so the editor can
	// reference the listbox while mentions are visible.
	$effect(() => {
		search.listId = listId;
		return () => {
			if (search.listId === listId) search.listId = null;
		};
	});

	const activeOptionId = $derived(
		search.selected ? comboboxOptionId(listId, mentionOptionKey(search.selected)) : null,
	);

	// A real empty result: no failures, no hints, and a term that matched
	// nothing — distinct from the loading and error rows above it.
	const showEmpty = $derived(
		!search.searching &&
			!search.failed &&
			kindHints.length === 0 &&
			!fileKind &&
			term !== '' &&
			search.candidates.length === 0,
	);
</script>

<div class="mb-2 flex max-h-72 flex-col gap-1">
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
	<ComboboxList
		id={listId}
		activeId={activeOptionId}
		label={t('chat.composer.mentions')}
		error={search.failed}
		errorLabel={t('chat.composer.searchUnavailable')}
		empty={showEmpty}
		emptyLabel={t('chat.composer.noResults', {
			kind: kind || t('chat.composer.matching'),
			term,
		})}
		class="min-h-0 flex-1"
	>
		{#each search.grouped as group (group.type)}
			<div class="flex flex-col gap-1">
				<p
					class="px-2 text-micro font-semibold uppercase text-muted-foreground"
					aria-hidden="true"
				>
					{group.type}
				</p>
				{#each group.items as hit (`${hit.kind}-${hit.id}`)}
					<ComboboxOption
						id={comboboxOptionId(listId, mentionOptionKey(hit))}
						active={hit === search.selected}
						selected={hit === search.selected}
						onmouseover={() => (search.selectedIndex = search.filtered.indexOf(hit))}
						onclick={() => onpick(hit)}
						class="border border-border bg-card text-left text-caption"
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
					</ComboboxOption>
				{/each}
			</div>
		{/each}
	</ComboboxList>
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
	{/if}
</div>
