<script lang="ts">
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import Icon from '../icons/Icon.svelte';
	import type { IconName } from '../icons/paths';
	import type { IconSizeLike } from '../icons/sizes';
	import { createDisabledReasonAnnouncer } from '../a11y.svelte';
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
		/**
		 * Reason shown while the button is disabled; enables the same
		 * focusable-disabled pattern as Button's `disabledReason`.
		 */
		disabledReason?: string;
		class?: string;
	}

	let {
		icon,
		label,
		variant = 'ghost',
		iconSize = 'md',
		compact = false,
		active = false,
		disabled,
		disabledReason,
		onclick,
		class: className = '',
		...rest
	}: Props = $props();

	// Native disabled stays the default; the focusable variant needs a reason.
	const focusableDisabled = $derived(
		Boolean(disabled) && typeof disabledReason === 'string' && disabledReason.length > 0,
	);

	const announcer = createDisabledReasonAnnouncer(() =>
		focusableDisabled ? disabledReason : undefined,
	);

	/** Click event shape Svelte attaches to button handlers. */
	type ButtonClickEvent = Parameters<NonNullable<HTMLButtonAttributes['onclick']>>[0];

	function handleClick(event: ButtonClickEvent): void {
		if (focusableDisabled) {
			event.preventDefault();
			event.stopImmediatePropagation();
			announcer.announce();
			return;
		}
		onclick?.(event);
	}
</script>

<button
	type="button"
	aria-label={label}
	title={focusableDisabled ? disabledReason : label}
	class={cn(
		buttonClass(variant, compact ? 'icon-sm' : 'icon'),
		active && 'bg-[hsl(var(--state-selected))]',
		focusableDisabled &&
			'pointer-events-auto aria-disabled:cursor-not-allowed aria-disabled:opacity-50',
		className,
	)}
	aria-disabled={focusableDisabled ? 'true' : undefined}
	disabled={focusableDisabled ? undefined : disabled || undefined}
	onclick={handleClick}
	{...rest}
>
	<Icon name={icon} size={iconSize} />
	{#if focusableDisabled}
		<span class="sr-only" aria-live="polite">{announcer.text}</span>
	{/if}
</button>
