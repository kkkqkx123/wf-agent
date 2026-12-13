<script lang="ts">
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import { cn } from '#lib/ui/cn';

	interface Props {
		/** Placeholder shape matching the content that replaces it. */
		variant?: 'lines' | 'cards' | 'table' | 'metrics';
		lines?: number;
		class?: string;
	}

	let { variant = 'lines', lines = 5, class: className = '' }: Props = $props();

	const BLOCKS = [0, 1, 2, 3, 4, 5];
	const ROWS = [0, 1, 2, 3, 4, 5, 6];
</script>

{#if variant === 'metrics'}
	<div class={cn('grid grid-cols-[repeat(auto-fit,minmax(min(100%,9rem),1fr))] gap-2', className)}>
		{#each BLOCKS as index (index)}
			<Skeleton shape="block" height="4.5rem" />
		{/each}
	</div>
{:else if variant === 'cards'}
	<div class={cn('grid gap-2 sm:grid-cols-2 xl:grid-cols-3', className)}>
		{#each BLOCKS as index (index)}
			<Skeleton shape="block" height="7rem" />
		{/each}
	</div>
{:else if variant === 'table'}
	<div class={cn('space-y-2', className)}>
		<Skeleton shape="block" height="2rem" class="rounded-md" />
		{#each ROWS as index (index)}
			<Skeleton shape="block" height="2.5rem" class="rounded-md" />
		{/each}
	</div>
{:else}
	<Skeleton {lines} class={className} />
{/if}
