<script lang="ts">
	import type { Snippet } from 'svelte';
	import RefreshButton from './RefreshButton.svelte';
	import { cn } from '#lib/ui/cn';

	interface Props {
		title: string;
		class?: string;
		actions?: Snippet;
		meta?: Snippet;
		/** Renders the shared reload control; omit to leave it to `actions`. */
		refreshing?: boolean;
		onrefresh?: () => void;
	}

	let { title, class: className = '', actions, meta, refreshing, onrefresh }: Props = $props();
</script>

<header class={cn('page-content flex flex-wrap items-start justify-between gap-3 py-3', className)}>
	<div class="min-w-0">
		<h1 class="truncate text-heading font-semibold tracking-tight text-foreground">
			{title}
		</h1>
		{#if meta}
			<div class="mt-1.5 flex flex-wrap items-center gap-2">
				{@render meta()}
			</div>
		{/if}
	</div>
	<div class="flex shrink-0 flex-wrap items-center gap-2">
		{#if onrefresh}
			<RefreshButton {refreshing} onclick={onrefresh} />
		{/if}
		{#if actions}
			{@render actions()}
		{/if}
	</div>
</header>
