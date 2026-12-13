<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLInputAttributes, 'type' | 'value' | 'oninput'> {
		value?: number;
		label?: string;
		class?: string;
		oninput?: (value: number) => void;
	}

	const generatedId = $props.id();

	let {
		value = $bindable(0),
		label,
		id = generatedId,
		class: className = '',
		oninput,
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<input
		{id}
		type="range"
		bind:value
		oninput={() => oninput?.(value)}
		class="h-2 w-full cursor-pointer accent-primary disabled:cursor-not-allowed disabled:opacity-60"
		{...rest}
	/>
{/snippet}

{#if label}
	<div class={cn('space-y-1', className)}>
		<label for={id} class="block text-caption text-muted-foreground">{label}</label>
		{@render control()}
	</div>
{:else}
	<div class={className}>
		{@render control()}
	</div>
{/if}
