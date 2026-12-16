<script lang="ts">
	import type { HTMLSelectAttributes } from 'svelte/elements';
	import Icon from '../icons/Icon.svelte';
	import { cn } from '../cn';
	import { message } from '#lib/i18n';

	interface Option {
		value: string;
		label: string | (() => string);
		disabled?: boolean;
	}

	interface Props extends Omit<
		HTMLSelectAttributes,
		'size' | 'children' | 'value' | 'onchange' | 'placeholder'
	> {
		value: string;
		options: Option[];
		size?: 'sm' | 'md';
		placeholder?: string | (() => string);
		label?: string;
		class?: string;
		onchange?: (value: string) => void;
	}

	const generatedId = $props.id();

	let {
		value = $bindable(''),
		options,
		size = 'md',
		placeholder = message('common.selectPlaceholder'),
		label,
		id = generatedId,
		class: className = '',
		onchange,
		...rest
	}: Props = $props();
</script>

{#snippet control()}
	<select
		{id}
		bind:value
		onchange={() => onchange?.(value)}
		class={cn(
			'w-full appearance-none rounded-md border border-input bg-card pl-2.5 pr-7 text-body text-foreground select-text transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring disabled:cursor-not-allowed disabled:opacity-60',
			size === 'sm' ? 'h-[var(--control-h-sm)] text-small' : 'h-[var(--control-h-md)]',
		)}
		{...rest}
	>
		{#if placeholder}
			<option value="" disabled
				>{typeof placeholder === 'function' ? placeholder() : placeholder}</option
			>
		{/if}
		{#each options as option (option.value)}
			<option value={option.value} disabled={option.disabled}
				>{typeof option.label === 'function' ? option.label() : option.label}</option
			>
		{/each}
	</select>
	<Icon
		name="chevron-down"
		size={14}
		class="pointer-events-none absolute right-2 text-muted-foreground"
	/>
{/snippet}

{#if label}
	<div class={cn('space-y-1', className)}>
		<label for={id} class="block text-caption text-muted-foreground">
			{label}
		</label>
		<div class="relative inline-flex w-full items-center">
			{@render control()}
		</div>
	</div>
{:else}
	<!-- Unlabelled selects keep the original inline-flex wrapper so existing
	     width classes keep sizing the control itself. -->
	<div class={cn('relative inline-flex items-center', className)}>
		{@render control()}
	</div>
{/if}
