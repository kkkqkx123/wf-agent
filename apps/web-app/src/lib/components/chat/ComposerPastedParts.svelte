<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import type { PastedPartView } from '#lib/chat/composer-pasted';
	import { t } from '#lib/i18n';

	interface Props {
		parts: PastedPartView[];
		onexpand: (index: number) => void;
		onremove: (index: number) => void;
	}

	let { parts, onexpand, onremove }: Props = $props();
</script>

{#if parts.length > 0}
	<div class="mb-2 flex flex-wrap gap-1.5" aria-label={t('chat.composer.pastedParts')}>
		{#each parts as part (part.index)}
			<span
				class="flex items-center gap-1.5 rounded-md border border-info/40 bg-info/10 px-2 py-1 font-mono text-micro text-info"
			>
				<button
					type="button"
					class="flex min-w-0 items-center gap-1 hover:underline"
					title={t('chat.composer.expandPasted')}
					aria-label={t('chat.composer.expandPasted')}
					onclick={() => onexpand(part.index)}
				>
					<Icon name="file" size="xs" class="shrink-0" />
					<span class="whitespace-nowrap">
						{t('chat.composer.pastedPart', { lines: part.lines, chars: part.chars })}
					</span>
					{#if part.preview}
						<span class="max-w-40 truncate text-muted-foreground">“{part.preview}”</span>
					{/if}
				</button>
				<button
					type="button"
					aria-label={t('chat.composer.removePasted')}
					title={t('chat.composer.removePasted')}
					class="hover:text-foreground"
					onclick={() => onremove(part.index)}
				>
					<Icon name="x" size="xs" />
				</button>
			</span>
		{/each}
	</div>
{/if}
