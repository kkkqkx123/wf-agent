<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { INPUT_BASE } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLInputAttributes, 'type' | 'value' | 'onchange' | 'size'> {
		/** Current number; the field edits it in place. */
		value?: number;
		label?: string;
		min?: number;
		max?: number;
		step?: number;
		size?: 'sm' | 'md';
		id?: string;
		disabled?: boolean;
		class?: string;
		onchange?: (value: number) => void;
	}

	const generatedId = $props.id();

	let {
		value = $bindable(0),
		label,
		min,
		max,
		step,
		size = 'md',
		id = generatedId,
		disabled = false,
		class: className = '',
		onchange,
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<input
		{id}
		type="number"
		bind:value
		{min}
		{max}
		{step}
		{disabled}
		onchange={() => onchange?.(value)}
		class={cn(
			INPUT_BASE,
			size === 'sm' ? 'h-[var(--control-h-sm)] text-small' : 'h-[var(--control-h-md)]',
			'tabular-nums',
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
