<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import JsonEditor from '#lib/ui/components/JsonEditor.svelte';
	import UnsavedChangesDialog from '#lib/ui/components/UnsavedChangesDialog.svelte';
	import { jsonErrorLine } from '#lib/services/templates';
	import type { ImportPreview } from '#lib/services/definitions';
	import { t } from '#lib/i18n';

	interface Props {
		open: boolean;
		text: string;
		error: string | null;
		busy: boolean;
		preview: ImportPreview | null;
		draftPreview: ImportPreview | null;
		previewStale: boolean;
		onpreview: () => void;
		onimportcreate: () => void;
		onimportdraft: () => void;
		ondiscard?: () => void;
	}

	let {
		open = $bindable(false),
		text = $bindable(''),
		error,
		busy,
		preview,
		draftPreview,
		previewStale,
		onpreview,
		onimportcreate,
		onimportdraft,
		ondiscard,
	}: Props = $props();

	let editor = $state<{ scrollToLine: (line: number) => void } | null>(null);
	let confirmOpen = $state(false);

	const errorLine = $derived(error ? jsonErrorLine(text, error) : null);
	const hasText = $derived(text.trim() !== '');
	const canCreate = $derived(
		preview !== null && !previewStale && preview.can_apply && preview.mode === 'create',
	);
	const canDraft = $derived(
		draftPreview !== null && !previewStale && draftPreview.can_apply && draftPreview.mode === 'draft',
	);

	function requestClose(): void {
		if (hasText) {
			open = true;
			confirmOpen = true;
			return;
		}
		open = false;
	}

	function discardText(): void {
		confirmOpen = false;
		text = '';
		open = false;
		ondiscard?.();
	}
</script>

<Dialog
	bind:open
	title={t('domain.templateImport.title')}
	description={t('domain.templateImport.description')}
	onclose={requestClose}
>
	<JsonEditor
		bind:this={editor}
		bind:value={text}
		{errorLine}
		placeholder={'{\n  "apiVersion": "wf.resource/v1",\n  "kind": "workflow",\n  …\n}'}
		label={t('domain.templateImport.jsonLabel')}
		minHeight="12rem"
	/>
	{#if error}
		<div
			class="mt-2 flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1.5"
		>
			<p class="text-caption text-destructive">
				{t('domain.templateEdit.syntaxError', {
					line: errorLine,
					error: error,
				})}
			</p>
			{#if errorLine}
				<Button variant="ghost" size="sm" onclick={() => editor?.scrollToLine(errorLine ?? 1)}>
					{t('domain.templateEdit.goToLine')}
				</Button>
			{/if}
		</div>
	{/if}

	{#if preview}
		<div class="mt-3 space-y-2 rounded-md border border-border bg-muted/30 p-3 text-caption">
			<div class="grid grid-cols-2 gap-x-3 gap-y-1">
				<span class="text-muted-foreground">{t('domain.templateImport.previewKind')}</span>
				<span class="font-mono">{preview.kind}</span>
				<span class="text-muted-foreground">{t('domain.templateImport.previewName')}</span>
				<span>{preview.name}</span>
				<span class="text-muted-foreground">{t('domain.templateImport.previewSourceId')}</span>
				<span class="font-mono">{preview.source_id}</span>
				<span class="text-muted-foreground">{t('domain.templateImport.previewTargetId')}</span>
				<span class="font-mono">{preview.target_id}</span>
				<span class="text-muted-foreground">{t('domain.templateImport.previewExists')}</span>
				<span>{preview.exists ? t('common.yes') : t('common.no')}</span>
				<span class="text-muted-foreground">{t('domain.templateImport.previewRevision')}</span>
				<span class="font-mono">{preview.base_revision} / {preview.current_revision}</span>
			</div>
			{#if previewStale}
				<p class="text-warning">{t('domain.templateImport.previewStale')}</p>
			{/if}
			{#if preview.errors.length > 0}
				<div>
					<p class="font-medium text-destructive">{t('domain.templateImport.previewErrors')}</p>
					<ul class="mt-1 list-disc pl-5 text-destructive">
						{#each preview.errors as item}
							<li>{item}</li>
						{/each}
					</ul>
				</div>
			{/if}
			{#if preview.warnings.length > 0}
				<div>
					<p class="font-medium text-warning">{t('domain.templateImport.previewWarnings')}</p>
					<ul class="mt-1 list-disc pl-5">
						{#each preview.warnings as item}
							<li>{item}</li>
						{/each}
					</ul>
				</div>
			{/if}
			{#if preview.conflict}
				<p class="text-destructive">{preview.conflict}</p>
			{/if}
			{#if draftPreview && !draftPreview.can_apply && draftPreview.conflict}
				<p class="text-destructive">{draftPreview.conflict}</p>
			{/if}
			{#if preview.impact}
				<p class="text-muted-foreground">{t('domain.templateImport.previewImpact')}</p>
			{/if}
		</div>
	{/if}

	{#snippet footer()}
		<div class="flex items-center justify-end gap-2">
			<Button variant="ghost" size="sm" onclick={requestClose}>{t('common.cancel')}</Button>
			<Button variant="outline" size="sm" disabled={busy || !hasText} onclick={() => onpreview()}>
				{busy ? t('domain.templateImport.previewing') : t('domain.templateImport.preview')}
			</Button>
			{#if preview}
				<Button
					size="sm"
					disabled={busy || !canCreate}
					onclick={() => onimportcreate()}
				>
					{busy ? t('domain.templateImport.importing') : t('domain.templateImport.importCreate')}
				</Button>
				<Button
					size="sm"
					variant="outline"
					disabled={busy || !canDraft}
					onclick={() => onimportdraft()}
				>
					{t('domain.templateImport.importDraft')}
				</Button>
			{/if}
		</div>
	{/snippet}
</Dialog>

<UnsavedChangesDialog
	bind:open={confirmOpen}
	title={t('domain.templateImport.discardTitle')}
	description={t('domain.templateImport.discardDescription')}
	discardLabel={t('domain.templateImport.discardLabel')}
	{busy}
	ondiscard={discardText}
/>
