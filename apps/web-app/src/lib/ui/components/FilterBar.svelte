<script lang="ts">
	import type { Snippet } from 'svelte';
	import Icon from '../icons/Icon.svelte';
	import Input from './Input.svelte';
	import Select from './Select.svelte';
	import { cn } from '../cn';
	import { message } from '#lib/i18n';

	interface Props {
		query: string;
		status?: string;
		statusOptions?: Array<{ value: string; label: string | (() => string) }>;
		placeholder?: string | (() => string);
		class?: string;
		trailing?: Snippet;
		/** Raised when the status selection changes so callers can refetch. */
		onstatuschange?: (value: string) => void;
		/** Raised on commit (Enter or blur) so callers can refetch server-side. */
		onquerychange?: (value: string) => void;
	}

	let {
		query = $bindable(''),
		status = $bindable(''),
		statusOptions = [],
		placeholder = message('common.filterPlaceholder'),
		class: className = '',
		trailing,
		onstatuschange,
		onquerychange,
	}: Props = $props();
</script>

<div class={cn('flex flex-wrap items-center gap-2', className)}>
	<div class="relative min-w-48 flex-1">
		<Icon
			name="search"
			size="sm"
			class="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
		/>
		<Input
			bind:value={query}
			{placeholder}
			class="pl-8"
			onchange={(event: Event) => onquerychange?.((event.currentTarget as HTMLInputElement).value)}
		/>
	</div>
	{#if statusOptions.length > 0}
		<Select
			bind:value={status}
			options={statusOptions}
			placeholder={message('common.allStatuses')}
			class="w-40"
			onchange={(value) => onstatuschange?.(value)}
		/>
	{/if}
	{#if trailing}
		<div class="flex items-center gap-2">{@render trailing()}</div>
	{/if}
</div>
