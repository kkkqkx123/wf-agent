<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { preferences } from '#lib/stores/preferences.svelte';
	import { behavior } from '#lib/stores/behavior.svelte';
	import { shortcutOverrides } from '#lib/shortcuts/registry';
	import { saveShortcutOverrides } from '#lib/shortcuts/settings';
	import {
		backupFilename,
		describeBackup,
		parseBackupDocument,
		serializeBackupDocument,
		type SettingsBackup,
	} from '#lib/services/portability';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';

	let backupFileInput = $state<HTMLInputElement | null>(null);

	// The parsed document waits here until the user picks a restore scope.
	let pendingBackup = $state<SettingsBackup | null>(null);
	let backupError = $state<string | null>(null);
	let backupMessage = $state('');
	let backupBusy = $state(false);

	// Server controls stay disabled until the backend document arrives.
	const serverUnreachable = $derived(!behavior.loaded && behavior.error !== null);

	// Export mirrors the full persisted preferences document so a backup
	// restores every user-visible local setting; see preferences.svelte.ts
	// for the canonical field list.
	function exportBackup(): void {
		const backup: SettingsBackup = {
			version: 1,
			preferences: {
				theme: preferences.theme,
				themePreset: preferences.themePreset,
				accent: preferences.accent,
				customTheme: preferences.customTheme,
				density: preferences.density,
				fontSize: preferences.fontSize,
				sidebarCollapsed: preferences.sidebarCollapsed,
				sidebarWidth: preferences.sidebarWidth,
				inspectorWidth: preferences.inspectorWidth,
				inspectorPinned: preferences.inspectorPinned,
				minimapMode: preferences.minimapMode,
				executionFloatExpanded: preferences.executionFloatExpanded,
				executionFloatHidden: preferences.executionFloatHidden,
				executionFloatLegend: preferences.executionFloatLegend,
				executionFloatSize: preferences.executionFloatSize,
				editorFontSize: preferences.editorFontSize,
				editorWordWrap: preferences.editorWordWrap,
				toolOutputPreviews: preferences.toolOutputPreviews,
				toolOutputDetail: preferences.toolOutputDetail,
				reasoningVisible: preferences.reasoningVisible,
				recapEnabled: preferences.recapEnabled,
				autoTitleMode: preferences.autoTitleMode,
				titleModel: preferences.titleModel,
				chatExecutionType: preferences.chatExecutionType,
			},
			shortcuts: shortcutOverrides(),
			behavior: {
				pageSize: behavior.pageSize,
				streamFollow: behavior.streamFollow,
				reduceMotion: behavior.reduceMotion,
			},
		};
		const blob = new Blob([serializeBackupDocument(backup)], {
			type: 'application/json',
		});
		const url = URL.createObjectURL(blob);
		const anchor = document.createElement('a');
		anchor.href = url;
		anchor.download = backupFilename();
		document.body.appendChild(anchor);
		anchor.click();
		anchor.remove();
		URL.revokeObjectURL(url);
		backupMessage = t('page.settings.backupDownloaded');
		backupError = null;
	}

	async function onBackupFileSelected(
		event: Event & { currentTarget: HTMLInputElement },
	): Promise<void> {
		const file = event.currentTarget.files?.[0] ?? null;
		pendingBackup = null;
		backupError = null;
		backupMessage = '';
		if (!file) return;
		try {
			const text = await file.text();
			pendingBackup = parseBackupDocument(text);
			backupMessage = t('page.settings.readyToRestore', { backup: describeBackup(pendingBackup) });
		} catch (error) {
			backupError = error instanceof Error ? error.message : t('page.settings.invalidBackup');
		} finally {
			event.currentTarget.value = '';
		}
	}

	function applyLocalBackup(): void {
		if (!pendingBackup) return;
		preferences.applyBackup(pendingBackup.preferences);
		saveShortcutOverrides({ ...pendingBackup.shortcuts });
		backupMessage = t('page.settings.localRestored');
		backupError = null;
		pendingBackup = null;
		toasts.success(t('page.settings.localSettingsRestored'));
	}

	async function applyFullBackup(): Promise<void> {
		if (!pendingBackup) return;
		backupBusy = true;
		try {
			preferences.applyBackup(pendingBackup.preferences);
			saveShortcutOverrides({ ...pendingBackup.shortcuts });
			behavior.applyBackup(pendingBackup.behavior);
			await behavior.save();
			if (behavior.error) {
				backupError = t('page.settings.serverPartFailed', { error: behavior.error });
				return;
			}
			backupError = null;
			backupMessage = t('page.settings.backupFullyRestored');
			pendingBackup = null;
			toasts.success(t('page.settings.settingsRestored'));
		} finally {
			backupBusy = false;
		}
	}
</script>

<div class="space-y-3">
	<Card title={t('page.settings.backup')} description={t('page.settings.backupDesc')}>
		<Button size="sm" variant="outline" onclick={exportBackup}>
			<Icon name="download" size="sm" />
			{t('page.settings.exportSettings')}
		</Button>
		{#if backupMessage && !pendingBackup}
			<p class="mt-2 text-caption text-muted-foreground">
				{backupMessage}
			</p>
		{/if}
	</Card>
	<Card title={t('page.settings.restore')} description={t('page.settings.restoreDesc')}>
		<input
			bind:this={backupFileInput}
			type="file"
			accept="application/json,.json"
			class="sr-only"
			onchange={(event) => void onBackupFileSelected(event)}
		/>
		<Button variant="outline" size="sm" onclick={() => backupFileInput?.click()}>
			<Icon name="file" size="sm" />
			{t('page.settings.chooseBackupFile')}
		</Button>
		{#if backupError}
			<p class="mt-2 text-caption text-destructive">{backupError}</p>
		{/if}
		{#if pendingBackup}
			<p class="mt-2 text-caption text-muted-foreground">
				{t('page.settings.willReplace', { backup: describeBackup(pendingBackup) })}
			</p>
			{#if serverUnreachable}
				<p class="mt-2 text-caption text-warning">
					{t('page.settings.localOnlyNote')}
				</p>
			{/if}
			<div class="mt-3 flex flex-wrap gap-2">
				<Button size="sm" variant="outline" onclick={applyLocalBackup}>
					{t('page.settings.restoreLocalOnly')}
				</Button>
				<Button
					size="sm"
					disabled={backupBusy || serverUnreachable}
					onclick={() => void applyFullBackup()}
				>
					<Icon name="upload" size="sm" />
					{backupBusy ? t('page.settings.restoring') : t('page.settings.restoreAll')}
				</Button>
				<Button
					size="sm"
					variant="ghost"
					onclick={() => {
						pendingBackup = null;
						backupMessage = '';
					}}
				>
					{t('common.cancel')}
				</Button>
			</div>
		{:else if backupMessage}
			<p class="mt-2 text-caption text-muted-foreground">
				{backupMessage}
			</p>
		{/if}
	</Card>
</div>
