<script lang="ts">
	import Button from './Button.svelte';
	import Icon from '../icons/Icon.svelte';
	import type { IconName } from '../icons/paths';
	import type { ButtonSize, ButtonVariant } from './variants';

	interface Props {
		label: string;
		confirmLabel: string;
		cancelLabel: string;
		icon?: IconName;
		variant?: ButtonVariant;
		/** Variant for the armed step; defaults to the trigger variant. */
		confirmVariant?: ButtonVariant;
		size?: ButtonSize;
		disabled?: boolean;
		class?: string;
		onconfirm: () => void;
	}

	let {
		label,
		confirmLabel,
		cancelLabel,
		icon,
		variant = 'outline',
		confirmVariant,
		size = 'sm',
		disabled = false,
		class: className = '',
		onconfirm,
	}: Props = $props();

	// The armed step lives inside the control so callers never own a
	// confirmation flag that could outlive the button that raised it.
	let armed = $state(false);
</script>

{#if armed}
	<Button
		variant={confirmVariant ?? variant}
		{size}
		{disabled}
		class={className}
		onclick={onconfirm}
	>
		{confirmLabel}
	</Button>
	<Button variant="ghost" {size} class={className} onclick={() => (armed = false)}>
		{cancelLabel}
	</Button>
{:else}
	<Button {variant} {size} {disabled} class={className} onclick={() => (armed = true)}>
		{#if icon}
			<Icon name={icon} size={13} />
		{/if}
		{label}
	</Button>
{/if}
