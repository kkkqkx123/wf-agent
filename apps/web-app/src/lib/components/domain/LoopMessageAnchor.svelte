<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import type { LoopAnchorStore } from '#lib/domain/loop-anchors.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		store: LoopAnchorStore;
		messageId: string;
	}

	let { store, messageId }: Props = $props();

	let draftText = $state('');

	const shown = $derived(store.anchorForMessage(messageId));
</script>

{#if shown}
	<div
		class="flex items-start gap-2 rounded-md border border-border/60 bg-muted px-2 py-1 text-micro text-muted-foreground"
	>
		<span class="min-w-0 flex-1 truncate">{shown.anchor.summary}</span>
		<button
			type="button"
			class="shrink-0 underline-offset-2 hover:underline"
			onclick={() => store.remove(shown.anchor.id)}
		>
			{t('domain.anchors.unfold')}
		</button>
	</div>
{:else if store.draftFor === messageId}
	<div class="flex flex-col gap-1.5">
		<textarea
			class="min-h-16 w-full rounded-md border border-border bg-card px-2 py-1 text-caption text-card-foreground"
			placeholder={t('domain.anchors.summaryPlaceholder')}
			bind:value={draftText}></textarea>
		<div class="flex gap-2">
			<Button
				variant="outline"
				size="sm"
				onclick={() => store.createToMessage(messageId, draftText)}
			>
				{t('domain.anchors.fold')}
			</Button>
			<Button variant="ghost" size="sm" onclick={() => (store.draftFor = null)}>
				{t('domain.anchors.cancel')}
			</Button>
		</div>
	</div>
{:else}
	<button
		type="button"
		class="text-micro text-muted-foreground underline-offset-2 hover:underline"
		onclick={() => {
			store.draftFor = messageId;
			draftText = '';
		}}
	>
		{t('domain.anchors.foldFromHere')}
	</button>
{/if}
