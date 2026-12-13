<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLInputAttributes, 'type' | 'checked' | 'onchange'> {
		checked?: boolean;
		label?: string;
		/** Keeps the label for assistive tech while showing the box alone. */
		hideLabel?: boolean;
		class?: string;
		onchange?: (checked: boolean) => void;
	}

	const generatedId = $props.id();

	let {
		checked = $bindable(false),
		label,
		hideLabel = false,
		id = generatedId,
		class: className = '',
		onchange,
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<input
		{id}
		type="checkbox"
		bind:checked
		aria-label={hideLabel ? label : undefined}
		onchange={(event) => {
			const next = (event.currentTarget as HTMLInputElement).checked;
			checked = next;
			onchange?.(next);
		}}
		class="h-3.5 w-3.5 shrink-0 cursor-pointer accent-primary disabled:cursor-not-allowed disabled:opacity-60"
		{...rest}
	/>
{/snippet}

{#if label && !hideLabel}
	<label
		class={cn('flex cursor-pointer items-center gap-1.5 text-caption text-foreground', className)}
	>
		{@render control()}
		<span>{label}</span>
	</label>
{:else}
	<span class={cn('flex items-center', className)}>
		{@render control()}
	</span>
{/if}
