<script lang="ts">
	import Badge from './Badge.svelte';
	import type { BadgeVariant } from './variants';
	import Icon from '../icons/Icon.svelte';
	import { statusIcon, statusLabel, statusTone, type StatusTone } from '../status';
	import { cn } from '../cn';

	interface Props {
		status: string | null | undefined;
		icon?: boolean;
		/** When false the badge renders only the status icon; the label is
		 * exposed to assistive tech and as a hover title. */
		label?: boolean;
		size?: 'sm' | 'md';
		class?: string;
	}

	let { status, icon = true, label = true, size = 'md', class: className = '' }: Props = $props();

	const TONE_VARIANT: Record<StatusTone, BadgeVariant> = {
		success: 'success',
		danger: 'danger',
		running: 'running',
		warning: 'warning',
		info: 'info',
		neutral: 'neutral',
	};

	const tone = $derived(statusTone(status));
	const variant = $derived(TONE_VARIANT[tone]);
	const iconName = $derived(statusIcon(status));
	const text = $derived(statusLabel(status));
</script>

<Badge
	{variant}
	title={label ? undefined : text}
	class={cn(size === 'sm' && 'px-1.5 py-0 text-micro', className)}
>
	{#if icon}
		<Icon
			name={iconName}
			size={size === 'sm' ? 11 : 12}
			class={tone === 'running' ? 'animate-spin' : ''}
		/>
	{/if}
	{#if label}
		{text}
	{:else}
		<span class="sr-only">{text}</span>
	{/if}
</Badge>
