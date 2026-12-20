<script lang="ts">
	/**
	 * Option row for the shared combobox primitive: a non-focusable
	 * `role="option"` row driven through `aria-activedescendant`. The row
	 * scrolls itself into view when it becomes active, so hosts never have
	 * to query the document for the current item. Disabled rows stay
	 * hoverable (so the host can explain why) but ignore clicks.
	 */
	import type { Snippet } from 'svelte';
	import { cn } from '../cn';

	interface Props {
		/** DOM id, referenced by `aria-activedescendant`. */
		id: string;
		/** Keyboard-highlighted row. */
		active: boolean;
		/** Committed selection, mirrored into `aria-selected`. */
		selected?: boolean;
		/** Greyed-out row; clicks are swallowed, hover stays live. */
		disabled?: boolean;
		onmouseover?: () => void;
		onclick?: () => void;
		class?: string;
		children: Snippet;
	}

	let {
		id,
		active,
		selected = false,
		disabled = false,
		onmouseover,
		onclick,
		class: className = '',
		children,
	}: Props = $props();

	let node: HTMLDivElement | null = $state(null);

	// Keyboard movement only moves the aria highlight, so the active row
	// scrolls its real element to stay visible inside the listbox.
	$effect(() => {
		if (active) node?.scrollIntoView({ block: 'nearest' });
	});

	// Merged after the host classes so the highlight wins over a caller
	// background (a card-styled option row, for example).
	const stateClass = $derived(
		disabled
			? 'text-muted-foreground'
			: active
				? 'bg-[hsl(var(--state-selected))] text-foreground'
				: 'hover:bg-[hsl(var(--state-hover))]',
	);

	function handleClick(): void {
		if (disabled) return;
		onclick?.();
	}
</script>

<!--
	Combobox options are driven through aria-activedescendant: focus stays
	on the combobox input, so the row must not be focusable and its pointer
	handlers only move the highlight (keyboard movement is the input's job).
-->
<!-- svelte-ignore a11y_interactive_supports_focus -->
<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<!-- svelte-ignore a11y_mouse_events_have_key_events -->
<div
	bind:this={node}
	{id}
	role="option"
	aria-selected={selected}
	aria-disabled={disabled || undefined}
	onmouseover={onmouseover}
	onclick={handleClick}
	class={cn('cursor-default rounded-md px-2 py-1.5 transition-colors', className, stateClass)}
>
	{@render children()}
</div>
