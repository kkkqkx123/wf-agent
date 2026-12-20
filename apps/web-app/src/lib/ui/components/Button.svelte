<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLAnchorAttributes, HTMLButtonAttributes } from 'svelte/elements';
	import { resolveHref } from '../link';
	import { createDisabledReasonAnnouncer } from '../a11y.svelte';
	import { buttonClass, type ButtonSize, type ButtonVariant } from './variants';
	import { cn } from '../cn';

	interface Props extends Omit<HTMLButtonAttributes, 'size'> {
		variant?: ButtonVariant;
		size?: ButtonSize;
		/** When set the button renders as a link. The host installs the
		 * route-to-URL resolver; without one the route is used verbatim. */
		href?: string;
		active?: boolean;
		/**
		 * Reason shown while the button is disabled. Set together with
		 * `disabled` it switches to the focusable-disabled pattern: the
		 * button keeps focus via `aria-disabled="true"` instead of the
		 * native attribute, the reason stays hoverable through `title`,
		 * and clicks are swallowed with a live-region announcement of the
		 * reason instead of firing `onclick`. Native `disabled` remains
		 * the default when no reason is given.
		 */
		disabledReason?: string;
		class?: string;
		children: Snippet;
	}

	let {
		variant = 'default',
		size = 'md',
		href,
		active = false,
		disabled,
		disabledReason,
		title,
		onclick,
		class: className = '',
		children,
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

	// The anchor keeps its original passthrough; the focusable-disabled
	// pattern only applies to the button element.
	const anchorRest = $derived(
		href ? ({ disabled, onclick, title, ...rest } as HTMLAnchorAttributes) : {},
	);
</script>

{#if href}
	<a
		href={resolveHref(href)}
		class={cn(buttonClass(variant, size), active && 'ring-1 ring-ring', className)}
		{...anchorRest}
	>
		{@render children()}
	</a>
{:else}
	<button
		type="button"
		class={cn(
			buttonClass(variant, size),
			active && 'ring-1 ring-ring',
			focusableDisabled &&
				'pointer-events-auto aria-disabled:cursor-not-allowed aria-disabled:opacity-50',
			className,
		)}
		disabled={focusableDisabled ? undefined : disabled || undefined}
		aria-disabled={focusableDisabled ? 'true' : undefined}
		title={title ?? (focusableDisabled ? disabledReason : undefined)}
		onclick={handleClick}
		{...rest}
	>
		{@render children()}
		{#if focusableDisabled}
			<span class="sr-only" aria-live="polite">{announcer.text}</span>
		{/if}
	</button>
{/if}
