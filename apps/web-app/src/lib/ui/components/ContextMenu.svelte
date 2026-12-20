<script lang="ts">
	import { t } from '#lib/i18n';
	import { onMount } from 'svelte';
	import { cn } from '../cn';

	export interface ContextMenuItem {
		id: string;
		label: string;
		disabled?: boolean;
		danger?: boolean;
		/** Human-readable reason shown for disabled items. */
		reason?: string;
	}

	interface Props {
		x: number;
		y: number;
		title: string;
		items: ContextMenuItem[];
		onaction: (id: string) => void;
		onclose: () => void;
	}

	let { x, y, title, items, onaction, onclose }: Props = $props();

	// Roving tabindex: one item owns the tab stop, arrow keys move real DOM
	// focus between items, and Enter/Space activate the focused item natively.
	// Hover and focus both track the same index; the menu remounts on every
	// open, so no effect is needed to resync.
	const firstEnabled = $derived(items.findIndex((item) => !item.disabled));
	let touched = $state(false);
	let hovered = $state(-1);
	const focused = $derived(touched ? hovered : firstEnabled);
	let menu: HTMLDivElement | null = $state(null);
	let itemRefs: (HTMLButtonElement | null)[] = [];
	/** Element that owned focus when the menu opened; Escape restores it. */
	let opener: HTMLElement | null = null;

	onMount(() => {
		opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
		const initial = firstEnabled >= 0 ? itemRefs[firstEnabled] : null;
		(initial ?? menu)?.focus();
		const closeOnWheel = (): void => onclose();
		window.addEventListener('wheel', closeOnWheel, { capture: true });
		return () => window.removeEventListener('wheel', closeOnWheel, { capture: true });
	});

	function point(delta: number): void {
		const base = focused >= 0 ? focused : 0;
		let next = base;
		for (let step = 0; step < items.length; step += 1) {
			next = (next + delta + items.length) % items.length;
			if (!items[next]?.disabled) break;
		}
		hovered = next;
		touched = true;
		itemRefs[next]?.focus();
	}

	function onKey(event: KeyboardEvent): void {
		if (event.key === 'Escape') {
			event.preventDefault();
			// Hand focus back to the element that opened the menu before the
			// menu unmounts and the reference would be lost.
			opener?.focus();
			onclose();
		} else if (event.key === 'ArrowDown') {
			event.preventDefault();
			point(1);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			point(-1);
		}
	}

	function hover(index: number): void {
		hovered = index;
		touched = true;
	}
</script>

<button
	type="button"
	aria-label={t('common.closeMenu')}
	class="fixed inset-0 z-scrim cursor-default bg-transparent"
	onclick={onclose}
></button>
<div
	bind:this={menu}
	role="menu"
	aria-label={title}
	tabindex={-1}
	class="fixed z-overlay w-52 surface-float p-1 outline-none select-none"
	style:left={`${Math.max(4, Math.min(x, window.innerWidth - 216))}px`}
	style:top={`${Math.max(4, Math.min(y, window.innerHeight - 40 - items.length * 32))}px`}
	onkeydown={onKey}
>
	<p class="px-2 py-1 text-micro text-muted-foreground">{title}</p>
	{#each items as item, index (item.id)}
		<button
			type="button"
			role="menuitem"
			bind:this={itemRefs[index]}
			tabindex={focused === index ? 0 : -1}
			disabled={item.disabled}
			title={item.disabled && item.reason ? item.reason : undefined}
			aria-disabled={item.disabled ? 'true' : undefined}
			class={cn(
				'flex w-full flex-col rounded-md px-2 py-1.5 text-left text-caption',
				item.danger ? 'text-destructive' : 'text-foreground',
				!item.disabled && focused === index && 'bg-[hsl(var(--state-selected))]',
				item.disabled && 'cursor-not-allowed opacity-40',
			)}
			onmouseenter={() => {
				if (!item.disabled) hover(index);
			}}
			onfocus={() => {
				if (!item.disabled) hover(index);
			}}
			onclick={() => onaction(item.id)}
		>
			<span>{item.label}</span>
			{#if item.disabled && item.reason}
				<span class="text-micro text-muted-foreground">{item.reason}</span>
			{/if}
		</button>
	{/each}
</div>
