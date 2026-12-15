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
		/** `bar` keeps the header on one dense row for workbench pages;
		 * `page` stacks a heading with its metadata for document pages. */
		density?: 'page' | 'bar';
		/** Bar headers that show metadata inline after the title instead of
		 * stacking it underneath; used when the row must stay one line. */
		inlineMeta?: boolean;
	}

	let {
		title,
		class: className = '',
		actions,
		meta,
		refreshing,
		onrefresh,
		density = 'page',
		inlineMeta = false,
	}: Props = $props();

	const bar = $derived(density === 'bar');
	const inline = $derived(bar && inlineMeta);
</script>

<header
	class={cn(
		'page-content flex items-center justify-between gap-3',
		bar ? 'h-12 shrink-0 border-b border-border' : 'py-3',
		!bar && 'flex-wrap items-start',
		className,
	)}
>
	<div class={cn('min-w-0 flex-1', inline && 'flex items-center gap-2')}>
		<h1
			class={cn(
				'truncate font-semibold tracking-tight text-foreground',
				bar ? 'text-title' : 'text-heading',
				inline && 'min-w-0',
			)}
		>
			{title}
		</h1>
		{#if meta}
			<div
				class={cn(
					'flex items-center gap-2',
					inline ? 'min-w-0 overflow-hidden' : `flex-wrap ${bar ? 'mt-0.5' : 'mt-1.5'}`,
				)}
			>
				{@render meta()}
			</div>
		{/if}
	</div>
	<div class="flex min-w-0 flex-wrap items-center justify-end gap-2">
		{#if onrefresh}
			<RefreshButton {refreshing} onclick={onrefresh} compact={bar} />
		{/if}
		{#if actions}
			{@render actions()}
		{/if}
	</div>
</header>
