<script lang="ts">
	import Badge from '#lib/ui/components/Badge.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import TuiPanel from '#lib/ui/components/TuiPanel.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import { git as gitStore } from '#lib/stores/git.svelte';
	import { effectiveHint } from '#lib/git/bindings';
	import { CONFIRM_DANGERS } from '#lib/git/workbench.svelte';
	import type { GitWorkbench } from '#lib/git/workbench.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		workbench: GitWorkbench;
	}

	let { workbench }: Props = $props();

	let hintControls = $derived(workbench.controls.slice(0, 3));
	let expanded = $state(false);
	let shownControls = $derived(expanded ? workbench.controls : workbench.controls.slice(0, 4));
	let hiddenCount = $derived(workbench.controls.length - shownControls.length);
	let candidates = $derived(
		(workbench.tokenResult.kind === 'prefix' || workbench.tokenResult.kind === 'help'
			? (workbench.tokenResult.candidates ?? [])
			: []
		).slice(0, 8),
	);

	$effect(() => {
		// Collapse the control strip when switching panels; the default stays at four.
		void workbench.panel;
		expanded = false;
	});
</script>

<TuiPanel
	title={t('domain.git.keyInputTitle')}
	description={t('domain.git.keyInputDescription')}
	descriptionClass="max-lg:hidden"
>
	<div class="flex items-end gap-2">
		<span
			class="shrink-0 rounded bg-muted px-1.5 py-1 font-mono text-micro font-semibold tracking-wider text-info uppercase"
			aria-label={t('domain.git.activePanel')}
		>
			[{workbench.panel}]
		</span>
		<div class="min-w-0 flex-1">
			<Input
				id="git-input"
				label={t('domain.git.keyLabel')}
				size="sm"
				bind:value={workbench.token}
				placeholder={t('common.gitShortcutHelp')}
				onkeydown={(event) => {
					if (event.key === 'Enter') void workbench.submitToken();
					else if (event.key === 'Escape') {
						// Clear first; an already-empty input leaves the field in one
						// step by returning focus to the board selection, matching
						// the window-level Esc fallback without a second keypress.
						if (workbench.token === '') {
							(event.target as HTMLInputElement | null)?.blur?.();
							workbench.focusBoardRowOrFirst(
								workbench.panel,
								workbench.selectedIdFor(workbench.panel) ?? undefined,
							);
						} else workbench.token = '';
					}
				}}
			/>
		</div>
		<Button size="sm" disabled={gitStore.busy} onclick={() => void workbench.submitToken()}
			>{t('domain.git.run')}</Button
		>
		<Button
			size="sm"
			variant="ghost"
			class="hidden sm:inline-flex"
			onclick={() => (workbench.helpOpen = true)}
		>
			{t('domain.git.pressForAll')}
		</Button>
		<IconButton
			icon="info"
			compact
			label={t('domain.git.allActions')}
			class="sm:hidden"
			onclick={() => (workbench.helpOpen = true)}
		/>
	</div>
	{#if workbench.pendingJump}
		<p class="mt-1 font-mono text-micro text-info max-lg:hidden" role="status">g…</p>
	{:else if workbench.tokenResult.kind === 'action'}
		<p class="mt-1 font-mono text-micro text-muted-foreground">
			{t('domain.git.willRun')}
			<span class="font-mono">{workbench.tokenResult.action}</span>
			{#if workbench.tokenResult.danger !== 'readonly' && workbench.tokenResult.danger !== 'recoverable'}
				<Badge variant="danger">{workbench.tokenResult.danger}</Badge>
			{/if}
		</p>
	{:else if candidates.length > 0}
		<div
			class="mt-1 flex flex-wrap gap-1"
			role="group"
			aria-label={t('domain.git.matchingActions')}
		>
			{#each candidates as candidate (candidate)}
				<Button
					size="sm"
					variant="outline"
					disabled={gitStore.busy}
					title={candidate}
					onclick={() => void workbench.runActionId(candidate)}
				>
					{workbench.controls.find((entry) => entry.id === candidate)?.name ?? candidate}
					<span class="text-muted-foreground">· {candidate}</span>
				</Button>
			{/each}
		</div>
	{:else if workbench.tokenResult.kind === 'empty' && hintControls.length > 0}
		<p class="mt-1 truncate font-mono text-micro text-muted-foreground max-lg:hidden">
			{hintControls.map((entry) => `${effectiveHint(entry)} ${entry.name}`).join(' · ')}
		</p>
	{/if}
	{#if shownControls.length > 0}
		<div
			class="mt-2 flex flex-nowrap items-center gap-1 overflow-x-auto border-t border-border pt-2 max-lg:mt-1 max-lg:pt-1"
			role="group"
			aria-label={t('domain.git.panelControls')}
		>
			{#each shownControls as control (control.id)}
				<Button
					size="sm"
					variant={control.id === shownControls[0].id ? 'outline' : 'ghost'}
					disabled={gitStore.busy}
					title={control.legacyKey
						? `${control.name} (${effectiveHint(control)} · ${control.legacyKey})`
						: `${control.name} (${effectiveHint(control)})`}
					onclick={() => void workbench.runActionId(control.id)}
					class={CONFIRM_DANGERS.has(control.danger) ? 'text-destructive' : ''}
				>
					<span class="text-muted-foreground">{effectiveHint(control)}</span>
					{control.name}
				</Button>
			{/each}
			{#if hiddenCount > 0 || expanded}
				<Button
					size="sm"
					variant="ghost"
					onclick={() => (expanded = !expanded)}
					title={expanded ? t('domain.git.showFewerControls') : t('domain.git.showMoreControls')}
				>
					{expanded
						? t('domain.git.showFewerControls')
						: `${t('domain.git.showMoreControls')} (${hiddenCount})`}
				</Button>
			{/if}
		</div>
	{/if}
	{#if gitStore.actionError}
		<p class="mt-1 font-mono text-micro text-destructive">
			{gitStore.actionError}
		</p>
	{/if}
</TuiPanel>
