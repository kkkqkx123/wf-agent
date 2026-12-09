<script lang="ts">
	import { describeAnchorPosition } from '#lib/chat/anchors';
	import type { LoopAnchorStore } from '#lib/domain/loop-anchors.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		store: LoopAnchorStore;
	}

	let { store }: Props = $props();
</script>

{#if store.anchors.length > 0}
	<details class="rounded-lg border border-border/60 bg-card px-3 py-2">
		<summary
			class="cursor-pointer text-micro text-muted-foreground underline-offset-2 hover:underline"
		>
			{t('domain.anchors.folded')} ({store.anchors.length})
		</summary>
		<ul class="mt-1.5 flex flex-col gap-1">
			{#each store.anchors as view (view.anchor.id)}
				<li class="flex items-start gap-2 rounded-md border border-border/60 px-2 py-1 text-micro">
					<span class="min-w-0 flex-1 text-card-foreground">
						<span class="font-mono text-muted-foreground"
							>{describeAnchorPosition(view.anchor)}</span
						>
						<span aria-hidden="true"> · </span>
						<span>{view.anchor.summary}</span>
					</span>
					<button
						type="button"
						class="shrink-0 text-muted-foreground underline-offset-2 hover:underline"
						onclick={() => store.remove(view.anchor.id)}
					>
						{t('domain.anchors.unfold')}
					</button>
				</li>
			{/each}
		</ul>
	</details>
{/if}
