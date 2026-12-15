<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { Snippet } from 'svelte';
	import PageHeader from './PageHeader.svelte';
	import { getPageBar } from './page-bar.svelte';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		title?: string;
		/** List and form pages center within the content width; workbench
		 * pages (canvas, inspector, terminal) fill the available width. */
		contained?: boolean;
		actions?: Snippet;
		meta?: Snippet;
		/** Tab strip; receives the id the content region answers to. */
		tabs?: Snippet<[string]>;
		/** Fixed controls between the tab strip and the scrolling content. */
		toolbar?: Snippet;
		/** Replaces the default title header when a workbench needs its own
		 * row (root path, session identity, pane toggles). */
		header?: Snippet;
		/** Density of the in-page header; workbench pages use `bar`. */
		headerDensity?: 'page' | 'bar';
		/** Full-bleed workbench: the content region owns its own gutter. */
		bleed?: boolean;
		/** Wide viewports render the default header's meta and actions in the
		 * top bar so the page keeps the row's height for content; narrow
		 * viewports fall back to the in-page header row. */
		mergeHeader?: boolean;
		refreshing?: boolean;
		onrefresh?: () => void;
		/** Stable id for the content region; defaults to a generated one that
		 * the tab strip points at. */
		contentId?: string;
		contentClass?: string;
		children: Snippet;
	}

	let {
		title = '',
		contained = true,
		actions,
		meta,
		tabs,
		toolbar,
		header,
		headerDensity = 'page',
		bleed = false,
		mergeHeader = false,
		refreshing,
		onrefresh,
		contentId,
		contentClass = '',
		children,
	}: Props = $props();

	const generatedId = $props.id();
	const panelId = $derived(contentId ?? generatedId);

	// A custom header owns its layout, so only the default header can lift.
	const lifted = $derived(mergeHeader && !header);
	const pageBar = getPageBar();
	const token = Symbol('page-bar-owner');

	function chrome(): {
		meta: Snippet | null;
		actions: Snippet | null;
		refreshing: boolean;
		onrefresh: (() => void) | null;
	} {
		return {
			meta: meta ?? null,
			actions: actions ?? null,
			refreshing: refreshing ?? false,
			onrefresh: onrefresh ?? null,
		};
	}

	$effect(() => {
		if (!pageBar) return;
		if (lifted) pageBar.show(token, chrome());
		else pageBar.release(token);
	});

	onDestroy(() => pageBar?.release(token));
</script>

<div class={cn('flex h-full min-h-0 flex-col', contained && 'page-container')}>
	{#if header}
		{@render header()}
	{:else}
		<PageHeader
			{title}
			{actions}
			{meta}
			{refreshing}
			{onrefresh}
			density={headerDensity}
			inlineMeta={headerDensity === 'bar'}
			class={lifted ? 'lg:hidden' : ''}
		/>
	{/if}

	{#if tabs}
		<div class="page-shell-tabs">
			{@render tabs(panelId)}
		</div>
	{/if}

	{#if toolbar}
		<div class="page-content">
			{@render toolbar()}
		</div>
	{/if}

	<div
		id={tabs ? panelId : undefined}
		role={tabs ? 'tabpanel' : undefined}
		aria-label={tabs ? t('common.sections') : undefined}
		class={cn('page-body min-h-0 flex-1 overflow-y-auto', bleed && '!p-0', contentClass)}
	>
		{@render children()}
	</div>
</div>

<style>
	/* The shell owns the horizontal rhythm of every slot, so tab strips keep
	 * their full-bleed divider while their items align with the header. */
	.page-shell-tabs > :global(*) {
		padding-inline: var(--page-pad);
	}
</style>
