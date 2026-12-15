<script lang="ts">
	import { createHotkeyRecorder } from '@tanstack/svelte-hotkeys';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import {
		effectiveHint,
		GIT_BINDINGS,
		gitKeyConflicts,
		type BindingItem,
	} from '#lib/git/bindings';
	import { setGitKeyOverride } from '#lib/git/keymap';
	import { t } from '#lib/i18n';

	interface Row {
		binding: BindingItem;
		keys: string;
		overridden: boolean;
	}

	/** Single-key git bindings (plus typed ones awaiting a key), grouped by panel below. */
	function readRows(): Row[] {
		return GIT_BINDINGS.filter((binding) => binding.aliases.length <= 1).map((binding) => ({
			binding,
			keys: effectiveHint(binding),
			overridden: effectiveHint(binding) !== binding.hint,
		}));
	}

	let rows = $state<Row[]>(readRows());
	let recordingId = $state<string | null>(null);
	let message = $state('');

	function refresh(): void {
		rows = readRows();
	}

	function displayKey(hotkey: string): string | null {
		if (hotkey.length === 1) return hotkey;
		if (hotkey.toLowerCase() === 'space') return null;
		return null;
	}

	const recorder = createHotkeyRecorder({
		onRecord: (hotkey) => {
			if (!recordingId) return;
			const id = recordingId;
			recordingId = null;
			const key = displayKey(String(hotkey));
			if (key === null) {
				message = t('domain.git.keymapSingleKeyOnly');
				refresh();
				return;
			}
			const conflicts = gitKeyConflicts(id, key).filter((entry) => entry.id !== id);
			if (conflicts.length > 0) {
				const globalHit = conflicts.find((entry) => entry.contexts.includes('global'));
				message = globalHit
					? t('domain.git.keymapConflictGlobal', { key, action: globalHit.name })
					: t('domain.git.keymapConflict', { key, action: conflicts[0].name });
				refresh();
				return;
			}
			setGitKeyOverride(id, key);
			message = t('domain.git.keymapRemapped', { key });
			refresh();
		},
		onCancel: () => {
			recordingId = null;
		},
		onClear: () => {
			if (!recordingId) return;
			setGitKeyOverride(recordingId, null);
			message = t('domain.git.keymapRestored');
			recordingId = null;
			refresh();
		},
	});

	function startRecording(id: string): void {
		message = '';
		recordingId = id;
		recorder.startRecording();
	}

	function restore(id: string): void {
		setGitKeyOverride(id, null);
		message = t('domain.git.keymapRestored');
		refresh();
	}
</script>

<Card title={t('domain.git.keymapTitle')} description={t('domain.git.keymapDescription')}>
	<div class="space-y-1">
		{#each rows as row (row.binding.id)}
			{@const contexts = row.binding.contexts.filter((context) => context !== 'global').join(', ')}
			<div class="flex items-center justify-between gap-3 rounded px-2 py-1.5">
				<div class="min-w-0">
					<p class="truncate text-body">{row.binding.name}</p>
					<p class="text-caption text-muted-foreground">
						{row.binding.id} · {contexts || 'global'}
					</p>
				</div>
				<div class="flex shrink-0 items-center gap-2">
					{#if recordingId === row.binding.id}
						<kbd class="animate-pulse rounded border border-border px-2 py-0.5 text-micro"
							>{t('domain.git.keymapRecording')}</kbd
						>
					{:else}
						<kbd class="rounded border border-border px-2 py-0.5 text-micro">{row.keys}</kbd>
					{/if}
					<Button size="sm" variant="outline" onclick={() => startRecording(row.binding.id)}>
						<Icon name="pencil" size={12} />
						{t('domain.git.keymapRecord')}
					</Button>
					{#if row.overridden}
						<Button size="sm" variant="ghost" onclick={() => restore(row.binding.id)}
							>{t('domain.git.keymapReset')}</Button
						>
					{/if}
				</div>
			</div>
		{/each}
	</div>
	{#if recordingId}
		<p class="mt-2 text-caption text-muted-foreground">{t('domain.git.keymapPressHint')}</p>
	{/if}
	{#if message}
		<p class="mt-2 text-caption text-muted-foreground">{message}</p>
	{/if}
</Card>
