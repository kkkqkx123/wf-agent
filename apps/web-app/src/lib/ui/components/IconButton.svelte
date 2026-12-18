<script lang="ts">
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import Icon from '../icons/Icon.svelte';
	import type { IconName } from '../icons/paths';
	import type { IconSizeLike } from '../icons/sizes';
	import { buttonClass, type ButtonVariant } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLButtonAttributes, 'children'> {
		icon: IconName;
		label: string;
		variant?: ButtonVariant;
		/** Icon scale step or explicit pixel value; named apart from Button's `size` steps. */
		iconSize?: IconSizeLike;
		compact?: boolean;
		active?: boolean;
		class?: string;
	}

	let {
		icon,
		label,
		variant = 'ghost',
		iconSize = 'md',
		compact = false,
		active = false,
		class: className = '',
		...rest
	}: Props = $props();
</script>

<button
	type="button"
	aria-label={label}
	title={label}
	class={cn(
		buttonClass(variant, compact ? 'icon-sm' : 'icon'),
		active && 'bg-[hsl(var(--state-selected))]',
		className,
	)}
	{...rest}
>
	<Icon name={icon} size={iconSize} />
</button>
