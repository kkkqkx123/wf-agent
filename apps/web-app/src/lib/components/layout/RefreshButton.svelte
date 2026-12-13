<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		/** Spinner replaces nothing: the button stays put so the header
		 * layout does not shift while a reload is in flight. */
		refreshing?: boolean;
		disabled?: boolean;
		/** Matches the compact icon step of the toolbar it sits in. */
		compact?: boolean;
		onclick: () => void;
	}

	let { refreshing = false, disabled = false, compact = false, onclick }: Props = $props();
</script>

{#if refreshing}
	<span class="flex items-center text-muted-foreground" role="status">
		<Icon name="loader" size={12} class="animate-spin" />
	</span>
{/if}
<IconButton icon="refresh" label={t('common.refresh')} {disabled} {compact} {onclick} />
