<script lang="ts">
	import Button from './Button.svelte';
	import Input from './Input.svelte';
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
		/** Word the user must type before the armed step unlocks. Reserved for
		 * irreversible bulk operations, where a second click is too cheap. */
		requireText?: string;
		/** Prompt shown next to the typed confirmation field. */
		requireTextLabel?: string;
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
		requireText,
		requireTextLabel,
		class: className = '',
		onconfirm,
	}: Props = $props();

	// The armed step lives inside the control so callers never own a
	// confirmation flag that could outlive the button that raised it.
	let armed = $state(false);
	let typed = $state('');
	let field = $state<HTMLInputElement | null>(null);

	const unlocked = $derived(
		requireText === undefined || typed.trim().toLowerCase() === requireText.trim().toLowerCase(),
	);

	function disarm(): void {
		armed = false;
		typed = '';
	}

	$effect(() => {
		if (armed && requireText !== undefined) field?.focus();
	});

	function onKeydown(event: KeyboardEvent): void {
		if (event.key === 'Escape') {
			event.stopPropagation();
			disarm();
			return;
		}
		if (event.key === 'Enter' && unlocked) {
			event.preventDefault();
			onconfirm();
		}
	}
</script>

{#if armed && requireText !== undefined}
	<div class={className}>
		{#if requireTextLabel}
			<label class="block text-caption text-muted-foreground" for={`${requireText}-confirm`}>
				{requireTextLabel}
			</label>
		{/if}
		<Input
			id={`${requireText}-confirm`}
			bind:element={field}
			bind:value={typed}
			{disabled}
			aria-label={requireTextLabel ?? requireText}
			class="mt-1 w-48 font-mono"
			onkeydown={onKeydown}
		/>
		<div class="mt-1 flex flex-wrap items-center gap-1">
			<Button
				variant={confirmVariant ?? 'destructive'}
				{size}
				disabled={disabled || !unlocked}
				onclick={onconfirm}
			>
				{confirmLabel}
			</Button>
			<Button variant="ghost" {size} onclick={disarm}>{cancelLabel}</Button>
		</div>
	</div>
{:else if armed}
	<Button
		variant={confirmVariant ?? variant}
		{size}
		{disabled}
		class={className}
		onclick={onconfirm}
	>
		{confirmLabel}
	</Button>
	<Button variant="ghost" {size} class={className} onclick={disarm}>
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
