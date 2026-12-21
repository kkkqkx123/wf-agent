<script lang="ts">
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import { git as gitStore } from '#lib/stores/git.svelte';
	import { bindingsFor, effectiveHint } from '#lib/git/bindings';
	import { CONFIRM_DANGERS, PARAM_LABELS } from '#lib/git/workbench.svelte';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();

	let localBindings = $derived(
		bindingsFor(workbench.panel).filter((binding) => binding.contexts.includes(workbench.panel)),
	);
	let globalBindings = $derived(
		bindingsFor(workbench.panel).filter((binding) => !binding.contexts.includes(workbench.panel)),
	);
	let helpQuery = $state('');
	$effect(() => {
		if (workbench.helpOpen) helpQuery = '';
	});
	let scopedBindings = $derived(
		[...localBindings, ...globalBindings].filter((binding) => {
			const needle = helpQuery.trim().toLowerCase();
			if (!needle) return true;
			return (
				binding.id.toLowerCase().includes(needle) ||
				binding.name.toLowerCase().includes(needle) ||
				binding.hint.toLowerCase() === needle ||
				effectiveHint(binding).toLowerCase() === needle ||
				binding.aliases.some((alias) => alias.toLowerCase() === needle)
			);
		}),
	);
</script>

<Dialog
	bind:open={workbench.dialogOpen}
	title={t('domain.git.actionTitle')}
	description={t('domain.git.actionDescription')}
>
	{#if workbench.dialogAction}
		<p class="mb-2 font-mono text-micro">{workbench.dialogAction}</p>
		{#each workbench.dialogParams as param (param)}
			<Input
				label={PARAM_LABELS[param] ?? param}
				size="sm"
				bind:value={workbench.dialogValues[param]}
				placeholder={PARAM_LABELS[param] ?? param}
			/>
		{/each}
		{#if workbench.dialogNeedsTypedConfirm}
			<div class="mt-2">
				<Input
					label={t('domain.git.confirmTarget', {
						target: workbench.dialogTarget || 'target',
					})}
					size="sm"
					bind:value={workbench.dialogConfirm}
					placeholder={workbench.dialogTarget || 'target'}
				/>
				{#if workbench.dialogConfirm.length > 0 && !workbench.dialogConfirmMatches}
					<p class="mt-1 text-micro text-destructive">
						{t('domain.git.confirmMismatch')}
					</p>
				{/if}
			</div>
		{/if}
	{/if}
	{#snippet footer()}
		<Button
			variant="ghost"
			size="sm"
			onclick={() => {
				workbench.dialogOpen = false;
				workbench.dialogAction = null;
			}}>{t('common.cancel')}</Button
		>
		<Button
			size="sm"
			disabled={gitStore.busy || !workbench.dialogCanSubmit}
			onclick={() => void workbench.confirmDialog()}>{t('common.confirm')}</Button
		>
	{/snippet}
</Dialog>

<Dialog
	bind:open={workbench.helpOpen}
	title={t('domain.git.actionsTitle')}
	description={t('domain.git.actionsDescription', { panel: workbench.panel })}
>
	<div class="space-y-1">
		<p
			class="px-2 pt-1 font-mono text-micro font-semibold tracking-wider text-muted-foreground uppercase"
		>
			{t('domain.git.navTitle')}
		</p>
		<p class="px-2 pb-1 font-mono text-micro text-muted-foreground">
			{t('domain.git.navBody')}
		</p>
		<div class="px-2 pb-1">
			<Input
				label={t('domain.git.helpSearch')}
				size="sm"
				bind:value={helpQuery}
				placeholder="rebase"
			/>
		</div>
		{#each scopedBindings as binding, index (binding.id)}
			{#if helpQuery.trim() === '' && index === 0 && localBindings.length > 0}
				<p
					class="px-2 pt-1 font-mono text-micro font-semibold tracking-wider text-muted-foreground uppercase"
				>
					{workbench.panel}
				</p>
			{/if}
			{#if helpQuery.trim() === '' && index === localBindings.length && localBindings.length > 0 && globalBindings.length > 0}
				<p
					class="px-2 pt-1 font-mono text-micro font-semibold tracking-wider text-muted-foreground uppercase"
				>
					{t('domain.git.globalBindings')}
				</p>
			{/if}
			<button
				type="button"
				onclick={() => {
					workbench.helpOpen = false;
					void workbench.runActionId(binding.id);
				}}
				class="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-micro hover:bg-[hsl(var(--state-hover))]"
			>
				<span
					>{binding.name}
					<span class="font-mono text-micro text-muted-foreground">{binding.id}</span></span
				>
				<span class="flex items-center gap-2">
					{#if CONFIRM_DANGERS.has(binding.danger)}
						<Badge variant="danger">{binding.danger}</Badge>
					{:else}
						<Badge variant="neutral">{binding.danger}</Badge>
					{/if}
					<span class="font-mono text-micro text-muted-foreground"
						>{binding.legacyKey
							? `${effectiveHint(binding)} · ${binding.legacyKey}`
							: effectiveHint(binding)}</span
					>
				</span>
			</button>
		{/each}
	</div>
</Dialog>

<Dialog
	bind:open={workbench.todoOpen}
	title={t('domain.git.todoTitle')}
	description={t('domain.git.todoDescription')}
>
	<Input label={t('domain.git.todoBase')} size="sm" bind:value={workbench.todoBase} />
	<ul class="mt-2 max-h-[40vh] space-y-1 overflow-y-auto">
		{#each workbench.todoRows as row, rowIndex (row.commit)}
			<li class="flex items-center gap-2">
				<Select
					size="sm"
					bind:value={row.command}
					options={workbench.todoCommands.map((command) => ({ value: command, label: command }))}
				/>
				<span class="min-w-0 flex-1 truncate font-mono text-micro" title={row.commit}>
					{row.subject}
				</span>
				<Button
					size="sm"
					variant="ghost"
					disabled={rowIndex === 0}
					onclick={() => workbench.moveTodoRow(row.commit, -1)}>↑</Button
				>
				<Button
					size="sm"
					variant="ghost"
					disabled={rowIndex === workbench.todoRows.length - 1}
					onclick={() => workbench.moveTodoRow(row.commit, 1)}>↓</Button
				>
				{#if rowIndex === 0}
					<Button size="sm" variant="ghost" onclick={() => workbench.removeTodoRow(row.commit)}
						>{t('common.delete')}</Button
					>
				{/if}
			</li>
		{/each}
	</ul>
	{#if workbench.todoRows.filter((row) => row.command === 'reword').length === 1}
		<div class="mt-2">
			<Input
				label={t('domain.git.todoMessage')}
				size="sm"
				bind:value={workbench.todoMessage}
				placeholder={t('domain.git.todoMessageHint')}
			/>
		</div>
	{/if}
	{#snippet footer()}
		<Button
			variant="ghost"
			size="sm"
			onclick={() => {
				workbench.todoOpen = false;
			}}>{t('common.cancel')}</Button
		>
		<Button
			size="sm"
			disabled={gitStore.busy ||
				workbench.todoRows.length === 0 ||
				workbench.todoBase.trim() === ''}
			onclick={() => void workbench.submitTodo()}>{t('common.confirm')}</Button
		>
	{/snippet}
</Dialog>
