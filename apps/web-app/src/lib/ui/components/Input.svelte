<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { INPUT_BASE } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLInputAttributes, 'size' | 'placeholder'> {
		value?: string;
		size?: 'sm' | 'md';
		label?: string;
		placeholder?: string | (() => string);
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
		class={cn(
			INPUT_BASE,
			size === 'sm' ? 'h-[var(--control-h-sm)] text-small' : 'h-[var(--control-h-md)]',
			className,
		)}
		{...rest}
	/>
{/snippet}

{#if label}
	<div class="space-y-1">
		<label for={id} class="block text-caption text-muted-foreground">
			{label}
		</label>
		{@render control()}
	</div>
{:else}
	{@render control()}
{/if}
