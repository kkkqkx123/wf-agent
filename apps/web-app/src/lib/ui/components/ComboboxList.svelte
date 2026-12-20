<script lang="ts">
	/**
	 * Listbox container for the shared combobox primitive. Renders the
	 * `role="listbox"` region, mirrors the active option into
	 * `aria-activedescendant`, and owns the tri-state feedback (loading /
	 * error with retry / empty) so hosts cannot silently collapse a failed
	 * fetch into "no results". Options are `ComboboxOption` children; the
	 * combobox input stays with the host, which links it through
	 * `aria-controls` / `aria-activedescendant`.
	 */
	import type { Snippet } from 'svelte';
	import Button from './Button.svelte';
	import Skeleton from './Skeleton.svelte';
	import { cn } from '../cn';

	interface Props {
		/** DOM id of the listbox; shared with the input's `aria-controls`. */
		id?: string;
		/** DOM id of the active option row, or null while nothing is active. */
		activeId?: string | null;
		/** Accessible name of the listbox. */
		label?: string;
		/** Show the loading row instead of the option children. */
		loading?: boolean;
		/** Show the error row instead of the option children. */
		error?: boolean;
		/** Show the empty row instead of the option children. */
		empty?: boolean;
		/** Text of the loading row. */
		loadingLabel?: string;
		/** Text of the error row. */
		errorLabel?: string;
		/** Text of the empty row. */
		emptyLabel?: string;
		/** Label of the retry button; the row only appears with `onretry`. */
		retryLabel?: string;
		/** Retry action for the error row. */
		onretry?: () => void;
		class?: string;
		children: Snippet;
	}

	let {
		id,
		activeId = null,
		label,
		loading = false,
		error = false,
		empty = false,
		loadingLabel,
		errorLabel,
		emptyLabel,
		retryLabel,
		onretry,
		class: className = '',
		children,
	}: Props = $props();
</script>

<!--
	In the combobox pattern focus stays on the input that drives this
	listbox through aria-controls / aria-activedescendant, so the listbox
	itself needs no tabindex of its own.
-->
<!-- svelte-ignore a11y_aria_activedescendant_has_tabindex -->
<div
	{id}
	role="listbox"
	aria-label={label}
	aria-activedescendant={activeId ?? undefined}
	class={cn('overflow-y-auto', className)}
>
	{#if loading}
		<div role="presentation" class="px-2 py-4" aria-label={loadingLabel}>
			<Skeleton shape="line" lines={3} />
		</div>
	{:else if error}
		<div role="presentation" class="flex flex-col items-center gap-2 px-2 py-4">
			<p class="text-center text-caption text-muted-foreground">{errorLabel}</p>
			{#if onretry}
				<Button variant="outline" size="sm" onclick={onretry}>{retryLabel}</Button>
			{/if}
		</div>
	{:else if empty}
		<p role="presentation" class="px-2 py-6 text-center text-caption text-muted-foreground">
			{emptyLabel}
		</p>
	{:else}
		{@render children()}
	{/if}
</div>
