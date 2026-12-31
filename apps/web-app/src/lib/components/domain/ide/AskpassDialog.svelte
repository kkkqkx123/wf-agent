<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { askpass } from '#lib/git/askpass.svelte';
	import { t } from '#lib/i18n';

	let answer = $state('');

	onMount(() => askpass.start());

	$effect(() => {
		const id = askpass.current?.id ?? '';
		void id;
		answer = '';
	});

	function submit(): void {
		const request = askpass.current;
		if (!request || askpass.submitting) return;
		void askpass.respond(request, answer, false);
	}

	function cancel(): void {
		const request = askpass.current;
		if (!request || askpass.submitting) return;
		void askpass.respond(request, '', true);
	}
</script>

<Dialog
	open={askpass.current !== null}
	title={t('page.ide.askpassTitle')}
	description={askpass.current?.prompt ?? ''}
	onclose={cancel}
>
	{#if askpass.current}
		<div class="space-y-2">
			{#if askpass.current.kind === 'confirm'}
				<p class="text-caption text-muted-foreground">{t('page.ide.askpassConfirmHint')}</p>
			{:else}
				<Input
					size="sm"
					type={askpass.current.kind === 'password' || askpass.current.kind === 'passphrase'
						? 'password'
						: 'text'}
					bind:value={answer}
					placeholder={t('page.ide.askpassPlaceholder')}
					onkeydown={(event) => {
						if (event.key === 'Enter') submit();
					}}
				/>
			{/if}
			{#if askpass.error}
				<p class="text-micro text-destructive">{askpass.error}</p>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<Button size="sm" variant="ghost" disabled={askpass.submitting} onclick={cancel}>
			{t('common.cancel')}
		</Button>
		{#if askpass.current?.kind === 'confirm'}
			<Button size="sm" variant="outline" disabled={askpass.submitting} onclick={() => void askpass.respond(askpass.current!, 'no', false)}>
				{t('page.ide.askpassNo')}
			</Button>
			<Button size="sm" variant="default" disabled={askpass.submitting} onclick={() => void askpass.respond(askpass.current!, 'yes', false)}>
				{t('page.ide.askpassYes')}
			</Button>
		{:else}
			<Button size="sm" variant="default" disabled={askpass.submitting} onclick={submit}>
				{t('common.confirm')}
			</Button>
		{/if}
	{/snippet}
</Dialog>
