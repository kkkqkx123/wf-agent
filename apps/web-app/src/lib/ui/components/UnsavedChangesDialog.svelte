<script lang="ts">
	import { t } from '#lib/i18n';
	import Button from './Button.svelte';
	import Dialog from './Dialog.svelte';

	interface Props {
		open: boolean;
		title?: string;
		description: string;
		discardLabel?: string;
		saveLabel?: string | null;
		busy?: boolean;
		ondiscard: () => void;
		onsave?: () => void;
		onstay?: () => void;
	}

	let {
		open = $bindable(false),
		title = t('common.unsavedChanges'),
		description,
		discardLabel = t('common.discardChanges'),
		saveLabel = null,
		busy = false,
		ondiscard,
		onsave,
		onstay,
	}: Props = $props();

	function stay(): void {
		open = false;
		onstay?.();
	}
</script>

<Dialog bind:open {title} {description} width="26rem" onclose={() => onstay?.()}>
	<p class="text-caption text-muted-foreground">{description}</p>
	{#snippet footer()}
		<div class="flex items-center justify-end gap-2">
			<Button variant="ghost" size="sm" disabled={busy} onclick={stay}
				>{t('common.keepEditing')}</Button
			>
			{#if saveLabel}
				<Button variant="outline" size="sm" disabled={busy} onclick={() => onsave?.()}>
					{busy ? t('common.saving') : saveLabel}
				</Button>
			{/if}
			<Button variant="destructive" size="sm" disabled={busy} onclick={() => ondiscard()}>
				{discardLabel}
			</Button>
		</div>
	{/snippet}
</Dialog>
