<script lang="ts">
	import { t } from '#lib/i18n';
	import type { Snippet } from 'svelte';
	import IconButton from './IconButton.svelte';
	import { trapFocus } from '../focus-trap';
	import { acquireOverlay, isTopOverlay, releaseOverlay } from '../overlay-stack';
	import { cn } from '../cn';

	interface Props {
		open: boolean;
		title?: string;
		side?: 'right' | 'bottom' | 'left';
		width?: string;
		height?: string;
		class?: string;
		onclose?: () => void;
		/** Extra header affordances placed before the close button. */
		action?: Snippet;
		children: Snippet;
		footer?: Snippet;
	}

	let {
		open = $bindable(false),
		title,
		side = 'right',
		width = '26rem',
		height = '70vh',
		class: className = '',
		onclose,
		action,
		children,
		footer,
	}: Props = $props();

	const titleId = $props.id();
	const overlayId = `${titleId}-overlay`;

	let panel = $state<HTMLDivElement | null>(null);

	$effect(() => {
		if (!open) return;
		acquireOverlay(overlayId);
		return () => releaseOverlay(overlayId);
	});

	$effect(() => {
		if (!open || !panel) return;
		const trap = trapFocus(panel, '[data-autofocus]');
		return () => trap.destroy();
	});

	function close(): void {
		open = false;
		onclose?.();
	}

	function onkeydown(event: KeyboardEvent): void {
		if (event.key !== 'Escape' || !open || !isTopOverlay(overlayId)) return;
		event.preventDefault();
		event.stopPropagation();
		close();
	}

	const panelGeometry = $derived(
		side === 'bottom'
			? `left:0;right:0;bottom:0;height:${height};`
			: side === 'left'
				? `left:0;top:0;bottom:0;width:${width};`
				: `right:0;top:0;bottom:0;width:${width};`,
	);
</script>

<svelte:window {onkeydown} />

{#if open}
	<div class="fixed inset-0 z-overlay">
		<button
			type="button"
			aria-label={t('common.closePanel')}
			class="animate-overlay-in absolute inset-0 bg-overlay"
			onclick={close}
		></button>
		<div
			bind:this={panel}
			role="dialog"
			aria-modal="true"
			aria-labelledby={title ? `${titleId}-title` : undefined}
			aria-label={title ? undefined : 'Panel'}
			tabindex="-1"
			style={panelGeometry}
			class={cn(
				'animate-panel-in absolute flex flex-col border-border bg-popover text-popover-foreground shadow-popover',
				side === 'bottom' ? 'border-t' : side === 'left' ? 'border-r' : 'border-l',
				className,
			)}
		>
			{#if title}
				<header
					class="flex items-center justify-between gap-2 border-b border-border px-4 py-2.5 select-none"
				>
					<h2 id={`${titleId}-title`} class="truncate text-title font-semibold">
						{title}
					</h2>
					<span class="flex shrink-0 items-center gap-1">
						{#if action}
							{@render action()}
						{/if}
						<IconButton icon="x" label={t('common.close')} compact onclick={close} />
					</span>
				</header>
			{/if}
			<div class="min-h-0 flex-1 overflow-y-auto px-4 py-3">
				{@render children()}
			</div>
			{#if footer}
				<footer
					class="flex items-center justify-end gap-2 border-t border-border px-4 py-2.5 select-none"
				>
					{@render footer()}
				</footer>
			{/if}
		</div>
	</div>
{/if}
