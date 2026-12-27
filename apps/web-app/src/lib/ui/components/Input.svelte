<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { INPUT_BASE } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLInputAttributes, 'size' | 'placeholder'> {
		value?: string;
		size?: 'sm' | 'md';
		label?: string;
		placeholder?: string | (() => string);
		/** Field-level error; renders aria-invalid and an id-linked message. */
		error?: string;
		/** Underlying element for imperative focus and selection. */
		element?: HTMLInputElement | null;
		class?: string;
	}

	const generatedId = $props.id();

	let {
		value = $bindable(''),
		size = 'md',
		label,
		placeholder,
		error,
		id = generatedId,
		element = $bindable(null),
		class: className = '',
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<input
		{id}
		bind:this={element}
		bind:value
		placeholder={typeof placeholder === 'function' ? placeholder() : placeholder}
		aria-invalid={error ? 'true' : undefined}
		aria-describedby={error ? `${id}-error` : undefined}
		class={cn(
			INPUT_BASE,
			size === 'sm' ? 'h-[var(--control-h-sm)] text-small' : 'h-[var(--control-h-md)]',
			className,
		)}
		{...rest}
	/>
{/snippet}

{#snippet errorText()}
	{#if error}
		<p id={`${id}-error`} class="text-caption text-destructive">{error}</p>
	{/if}
{/snippet}

{#if label}
	<div class="space-y-1">
		<label for={id} class="block text-caption text-muted-foreground">
			{label}
		</label>
		{@render control()}
		{@render errorText()}
	</div>
{:else}
	{@render control()}
	{@render errorText()}
{/if}
