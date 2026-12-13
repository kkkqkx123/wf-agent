<script lang="ts">
	import type { HTMLTextareaAttributes } from 'svelte/elements';
	import { INPUT_BASE } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLTextareaAttributes, 'placeholder'> {
		value?: string;
		label?: string;
		placeholder?: string | (() => string);
		/** Underlying element for imperative focus and selection. */
		element?: HTMLTextAreaElement | null;
		class?: string;
	}

	const generatedId = $props.id();

	let {
		value = $bindable(''),
		label,
		placeholder,
		id = generatedId,
		element = $bindable(null),
		class: className = '',
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<textarea
		{id}
		bind:this={element}
		bind:value
		placeholder={typeof placeholder === 'function' ? placeholder() : placeholder}
		class={cn(INPUT_BASE, 'min-h-20 resize-y py-2 leading-relaxed', className)}
		{...rest}></textarea>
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
