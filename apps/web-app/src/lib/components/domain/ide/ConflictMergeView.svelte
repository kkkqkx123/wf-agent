<script lang="ts">
	import Button from '#lib/ui/components/Button.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { syncScrollOffset } from '#lib/ide/merge';
	import { t } from '#lib/i18n';

	interface Props {
		value: string;
		ours: string;
		theirs: string;
		onInput?: (next: string) => void;
		onTakeAll?: (choice: 'ours' | 'theirs') => void;
		onClose?: () => void;
	}

	let { value, ours, theirs, onInput, onTakeAll, onClose }: Props = $props();

	let oursPane: HTMLPreElement | undefined = $state();
	let theirsPane: HTMLPreElement | undefined = $state();
	let middlePane: HTMLTextAreaElement | null = $state(null);
	let syncing = false;

	function syncFrom(
		source: HTMLElement | null | undefined,
		targets: Array<HTMLElement | null | undefined>,
	): void {
		if (!source || syncing) return;
		syncing = true;
		for (const target of targets) {
			if (!target || target === source) continue;
			target.scrollTop = syncScrollOffset(
				source.scrollTop,
				source.scrollHeight,
				source.clientHeight,
				target.scrollHeight,
				target.clientHeight,
			);
		}
		syncing = false;
	}
</script>

<div class="flex h-full min-h-0 flex-col">
	<div class="flex items-center gap-2 border-b border-border bg-muted/30 px-3 py-1 text-micro">
		<span class="font-medium">{t('page.ide.mergeViewTitle')}</span>
		<span class="flex-1"></span>
		{#if onTakeAll}
			<Button size="sm" variant="ghost" onclick={() => onTakeAll?.('ours')}>
				{t('page.ide.conflictAllOurs')}
			</Button>
			<Button size="sm" variant="ghost" onclick={() => onTakeAll?.('theirs')}>
				{t('page.ide.conflictAllTheirs')}
			</Button>
		{/if}
		<IconButton icon="x" label={t('common.close')} compact variant="ghost" onclick={() => onClose?.()} />
	</div>
	<div class="grid min-h-0 flex-1 grid-cols-3 divide-x divide-border">
		<div class="flex min-h-0 min-w-0 flex-col">
			<div class="border-b border-border px-2 py-0.5 text-micro text-muted-foreground">
				{t('page.ide.mergeOurs')}
			</div>
			<pre
				bind:this={oursPane}
				class="min-h-0 flex-1 overflow-auto whitespace-pre p-2 font-mono text-micro"
				onscroll={() => syncFrom(oursPane, [middlePane, theirsPane])}>{ours}</pre
			>
		</div>
		<div class="flex min-h-0 min-w-0 flex-col">
			<div class="border-b border-border px-2 py-0.5 text-micro text-muted-foreground">
				{t('page.ide.mergeResult')}
			</div>
			<Textarea
				bind:element={middlePane}
				class="min-h-0 flex-1 resize-none rounded-none border-0 bg-background p-2 font-mono text-micro outline-none"
				value={value}
				spellcheck={false}
				oninput={(event) => onInput?.((event.currentTarget as HTMLTextAreaElement).value)}
				onscroll={() => syncFrom(middlePane, [oursPane, theirsPane])}
			/>
		</div>
		<div class="flex min-h-0 min-w-0 flex-col">
			<div class="border-b border-border px-2 py-0.5 text-micro text-muted-foreground">
				{t('page.ide.mergeTheirs')}
			</div>
			<pre
				bind:this={theirsPane}
				class="min-h-0 flex-1 overflow-auto whitespace-pre p-2 font-mono text-micro"
				onscroll={() => syncFrom(theirsPane, [oursPane, middlePane])}>{theirs}</pre
			>
		</div>
	</div>
</div>
