<script lang="ts">
	import type { Snippet } from 'svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import PageSkeleton from './PageSkeleton.svelte';
	import type { IconName } from '#lib/ui/icons/paths';
	import { cn } from '#lib/ui/cn';
	import { t } from '#lib/i18n';

	interface Props {
		loading?: boolean;
		error?: string | null;
		empty?: boolean;
		emptyTitle?: string;
		emptyDescription?: string;
		emptyIcon?: IconName;
		emptyTone?: 'default' | 'brand';
		emptyActions?: Snippet;
		/** Placeholder shape for the loading state. */
		skeleton?: 'lines' | 'cards' | 'table' | 'metrics';
		skeletonLines?: number;
		errorTitle?: string;
		/** State branches render inside a panel. Turn it off when the state
		 * already sits inside a card or another framed surface. */
		panel?: boolean;
		class?: string;
		onretry?: () => void;
		children: Snippet;
	}

	let {
		loading = false,
		error = null,
		empty = false,
		emptyTitle = '',
		emptyDescription,
		emptyIcon,
		emptyTone = 'default',
		emptyActions,
		skeleton = 'lines',
		skeletonLines = 5,
		errorTitle = '',
		panel = true,
		class: className = '',
		onretry,
		children,
	}: Props = $props();

	// Defaults resolve at render time so they follow the active locale.
	const resolvedEmptyTitle = $derived(emptyTitle || t('layout.pageState.nothingToShow'));
	const resolvedErrorTitle = $derived(errorTitle || t('layout.pageState.failedToLoad'));
</script>

<!-- Loading wins over error so a retry keeps the skeleton until it settles. -->
{#if loading}
	<PageSkeleton
		variant={skeleton}
		lines={skeletonLines}
		class={cn(panel && skeleton === 'lines' && 'surface p-4', className)}
	/>
{:else if error}
	<ErrorState
		title={resolvedErrorTitle}
		description={error}
		{onretry}
		class={cn(panel && 'surface', className)}
	/>
{:else if empty}
	<EmptyState
		title={resolvedEmptyTitle}
		description={emptyDescription}
		tone={emptyTone}
		class={cn(panel && 'surface', className)}
		{...emptyIcon ? { icon: emptyIcon } : {}}
	>
		{#snippet actions()}
			{#if emptyActions}
				{@render emptyActions()}
			{/if}
		{/snippet}
	</EmptyState>
{:else}
	{@render children()}
{/if}
