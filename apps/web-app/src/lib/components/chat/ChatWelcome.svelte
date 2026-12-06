<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { getLocale, t, type MessageKey } from '#lib/i18n';
	import {
		listStarters,
		normalizeStarterLocale,
		recordStarterUsage,
		toSuggestion,
		type StarterSuggestion,
	} from '#lib/services/starters';
	import type { ChatSessionController } from '#lib/chat/chat-session.svelte';

	interface Props {
		controller: ChatSessionController;
	}

	let { controller }: Props = $props();

	// Fallback entries when the backend is unreachable or returns nothing.
	// They carry no id, so a pick records no usage.
	const FALLBACK_KEYS = [
		'chat.chatComposerBar.suggestSummary',
		'chat.chatComposerBar.suggestTools',
		'chat.chatComposerBar.suggestPlan',
	] as const satisfies readonly MessageKey[];

	let starters = $state<StarterSuggestion[] | null>(null);
	let request = 0;

	const locale = $derived(getLocale());
	const fallback = $derived<StarterSuggestion[]>(
		FALLBACK_KEYS.map((key) => ({ title: t(key), content: t(key) })),
	);
	const suggestions = $derived(starters === null ? [] : starters.length > 0 ? starters : fallback);

	async function load(rawLocale: string, attempt: number): Promise<void> {
		const lang = normalizeStarterLocale(rawLocale) || 'en';
		try {
			let rows = await listStarters({ locale: lang });
			if (attempt !== request) return;
			if (rows.length === 0 && lang !== 'en') {
				rows = await listStarters({ locale: 'en' });
			}
			if (attempt !== request) return;
			starters = rows.filter((row) => row.enabled).map(toSuggestion);
		} catch {
			if (attempt !== request) return;
			// An unreachable backend keeps the i18n fallback.
			starters = [];
		}
	}

	$effect(() => {
		request += 1;
		starters = null;
		void load(locale, request);
	});

	async function select(suggestion: StarterSuggestion): Promise<void> {
		if (controller.sendPrompt(suggestion.content) && suggestion.id) {
			await recordStarterUsage(suggestion.id);
		}
	}
</script>

<div class="flex h-full min-h-0 flex-col items-center justify-center overflow-y-auto px-4 py-10">
	<div
		class="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-brand text-brand-foreground shadow-frost"
	>
		<Icon name="sparkles" size={22} />
	</div>

	<h1 class="mt-5 text-center text-heading font-semibold tracking-tight text-foreground">
		{t('chat.welcome.title')}
	</h1>
	<p class="mt-2 max-w-xl text-center text-body text-muted-foreground">
		{t('chat.welcome.subtitle')}
	</p>

	{#if suggestions.length > 0}
		<div class="mt-8 grid w-full max-w-3xl gap-3 sm:grid-cols-2">
			{#each suggestions as suggestion (suggestion.id ?? suggestion.title)}
				<button
					type="button"
					onclick={() => void select(suggestion)}
					class="group flex flex-col gap-1 rounded-xl border border-border bg-card px-4 py-3 text-left transition-colors hover:border-[hsl(var(--border-strong))] hover:bg-[hsl(var(--state-hover))] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				>
					<span class="flex items-center gap-2 text-body font-medium text-foreground">
						<Icon name="sparkles" size={14} class="shrink-0 text-muted-foreground" />
						<span class="truncate">{suggestion.title}</span>
					</span>
					<span class="line-clamp-2 text-caption text-muted-foreground">
						{suggestion.content}
					</span>
				</button>
			{/each}
		</div>
	{/if}
</div>
