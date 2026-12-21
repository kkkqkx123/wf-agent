<script lang="ts">
	import { t } from '#lib/i18n';
	import type { Snippet } from 'svelte';
	import IconButton from './IconButton.svelte';
	import { trapFocus } from '../focus-trap';
	import { acquireOverlay, isTopOverlay, releaseOverlay } from '../overlay-stack';
	import { cn } from '../cn';

	interface Props {
		open: boolean;
		title: string;
		description?: string;
		width?: string;
		class?: string;
		onclose?: () => void;
		children: Snippet;
		footer?: Snippet;
	}

	let {
		open = $bindable(false),
		title,
		description,
		width = '32rem',
		class: className = '',
		onclose,
		children,
		footer,
	}: Props = $props();

	const titleId = $props.id();
	const overlayId = `${titleId}-overlay`;
	const descriptionId = `${titleId}-desc`;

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
</script>

<svelte:window {onkeydown} />

{#if open}
	<div class="fixed inset-0 z-overlay flex items-center justify-center p-4">
		<!-- Backdrop uses the restrained frost reserved for overlays. -->
		<button
			type="button"
			aria-label={t('common.closeDialog')}
			class="animate-overlay-in absolute inset-0 bg-overlay backdrop-blur-[2px]"
			onclick={close}
		></button>
		<div
			bind:this={panel}
			role="dialog"
			aria-modal="true"
			aria-labelledby={`${titleId}-title`}
			aria-describedby={description ? descriptionId : undefined}
			tabindex="-1"
			style:width
			class={cn(
				'animate-panel-in relative max-h-[85vh] w-full overflow-hidden surface-float rounded-xl',
				className,
			)}
		>
			<header
				class="flex items-start justify-between gap-3 border-b border-border px-4 py-3 select-none"
			>
				<div class="min-w-0">
					<h2 id={`${titleId}-title`} class="text-title font-semibold">
						{title}
					</h2>
					{#if description}
						<p id={descriptionId} class="mt-0.5 text-caption text-muted-foreground">
							{description}
						</p>
					{/if}
				</div>
				<IconButton icon="x" label={t('common.close')} compact onclick={close} />
			</header>
			<div class="max-h-[60vh] overflow-y-auto px-4 py-3">
				{@render children()}
			</div>
			{#if footer}
				<footer
					class="flex items-center justify-end gap-2 border-t border-border px-4 py-3 select-none"
				>
					{@render footer()}
				</footer>
			{/if}
		</div>
	</div>
{/if}
