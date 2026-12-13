<script lang="ts">
	import { onMount } from 'svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import NumberInput from '#lib/ui/components/NumberInput.svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import PageState from '#lib/components/layout/PageState.svelte';
	import { behavior } from '#lib/stores/behavior.svelte';
	import {
		DEFAULT_RETENTION_SETTINGS,
		loadRetentionSettings,
		saveRetentionSettings,
		scanRetention,
		type RetentionSettings,
	} from '#lib/services/retention';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';

	interface Props {
		/** Which server-side track to show; both edit the same behavior store. */
		section: 'execution' | 'notifications';
	}

	let { section }: Props = $props();

	// Server controls stay disabled until the backend document arrives.
	const serverUnreachable = $derived(!behavior.loaded && behavior.error !== null);

	const PAGE_SIZE_OPTIONS = [
		{ value: '25', label: '25' },
		{ value: '50', label: '50' },
		{ value: '100', label: '100' },
	];

	let pageSize = $derived(String(behavior.pageSize));

	let retention = $state<RetentionSettings>(structuredClone(DEFAULT_RETENTION_SETTINGS));
	let retentionLoading = $state(false);
	let retentionBusy = $state(false);
	let retentionScanResult = $state('');

	async function loadRetention(): Promise<void> {
		retentionLoading = true;
		try {
			retention = await loadRetentionSettings();
		} catch (error) {
			toasts.error(
				t('page.settings.serverPrefsUnavailable'),
				error instanceof Error ? error.message : String(error),
			);
		} finally {
			retentionLoading = false;
		}
	}

	async function saveRetention(): Promise<void> {
		retentionBusy = true;
		try {
			retention = await saveRetentionSettings(retention);
			toasts.success(t('page.settings.retentionSaved'));
		} catch (error) {
			toasts.error(
				t('page.settings.retentionSaveFailed'),
				error instanceof Error ? error.message : String(error),
			);
		} finally {
			retentionBusy = false;
		}
	}

	async function previewRetention(): Promise<void> {
		retentionBusy = true;
		try {
			const report = await scanRetention(true);
			retentionScanResult = t('page.settings.retentionScanResult', {
				archived: report.executions_archived,
				deleted: report.executions_deleted,
				checkpoints: report.checkpoints_removed,
				tasks: report.tasks_removed,
				triggers: report.trigger_executions_removed,
			});
		} catch (error) {
			toasts.error(
				t('page.settings.retentionScanFailed'),
				error instanceof Error ? error.message : String(error),
			);
		} finally {
			retentionBusy = false;
		}
	}

	onMount(() => {
		void loadRetention();
	});
</script>

<PageState
	loading={behavior.loading}
	error={serverUnreachable ? behavior.error : null}
	errorTitle={t('page.settings.serverPrefsUnavailable')}
	onretry={() => void behavior.load()}
>
	{#if section === 'execution'}
		<div class="space-y-3">
			<p class="text-caption text-muted-foreground">
				{t('page.settings.serverSectionNote')}
			</p>
			{#if behavior.loaded && behavior.error}
				<p class="text-caption text-destructive">
					{t('page.settings.serverUpdateFailed', {
						error: behavior.error ?? '',
					})}
				</p>
			{/if}
			<Card title={t('page.settings.retention')} description={t('page.settings.retentionDesc')}>
				<Switch
					checked={retention.enabled}
					label={t('page.settings.retentionEnabled')}
					onchange={(value) => (retention.enabled = Boolean(value))}
				/>
				<Switch
					checked={retention.dry_run}
					label={t('page.settings.retentionDryRun')}
					class="mt-2"
					onchange={(value) => (retention.dry_run = Boolean(value))}
				/>
				<div class="mt-3 grid gap-3 sm:grid-cols-2">
					<NumberInput
						min={1}
						label={t('page.settings.retentionCheckpointDays')}
						bind:value={retention.checkpoints.max_age_days}
						class="w-32"
					/>
					<NumberInput
						min={1}
						label={t('page.settings.retentionCheckpointLimit')}
						bind:value={retention.checkpoints.max_checkpoints}
						class="w-32"
					/>
					<NumberInput
						min={1}
						label={t('page.settings.retentionFileDays')}
						bind:value={retention.file_checkpoints.history_max_age_days}
						class="w-32"
					/>
					<NumberInput
						min={1}
						label={t('page.settings.retentionHistoryDays')}
						bind:value={retention.executions.history_retention_days}
						class="w-32"
					/>
					<NumberInput
						min={0}
						label={t('page.settings.retentionKeepRecent')}
						bind:value={retention.executions.keep_recent}
						class="w-32"
					/>
					<NumberInput
						min={1}
						label={t('page.settings.retentionTaskDays')}
						bind:value={retention.tasks.retention_days}
						class="w-32"
					/>
					<NumberInput
						min={1}
						label={t('page.settings.retentionTriggerDays')}
						bind:value={retention.tasks.trigger_retention_days}
						class="w-32"
					/>
				</div>
				<div class="mt-3 flex flex-wrap gap-2">
					<Button
						size="sm"
						disabled={retentionBusy || retentionLoading}
						onclick={() => void saveRetention()}
					>
						{t('page.settings.retentionSave')}
					</Button>
					<Button
						size="sm"
						variant="outline"
						disabled={retentionBusy || retentionLoading}
						onclick={() => void previewRetention()}
					>
						{retentionBusy
							? t('page.settings.retentionScanning')
							: t('page.settings.retentionScan')}
					</Button>
				</div>
				{#if retentionScanResult}
					<p class="mt-2 text-caption text-muted-foreground">{retentionScanResult}</p>
				{/if}
			</Card>
			<Card title={t('page.settings.paging')} description={t('page.settings.pagingDesc')}>
				<Select
					value={pageSize}
					options={PAGE_SIZE_OPTIONS}
					placeholder={t('page.settings.pageSize')}
					class="w-40"
					disabled={serverUnreachable}
					onchange={(value) => {
						behavior.pageSize = Number(value) || 50;
					}}
				/>
			</Card>
			<Card
				title={t('page.settings.liveUpdates')}
				description={t('page.settings.storedServerSide')}
			>
				<Switch
					checked={behavior.streamFollow}
					label={t('page.settings.followStream')}
					class="mt-2"
					disabled={serverUnreachable}
					onchange={() => {
						behavior.streamFollow = !behavior.streamFollow;
					}}
				/>
			</Card>
		</div>
	{:else}
		<div class="space-y-3">
			<p class="text-caption text-muted-foreground">
				{t('page.settings.toastPreviewNote')}
			</p>
			<Card title={t('page.settings.toasts')}>
				<div class="mt-1 flex gap-2">
					<Button
						variant="outline"
						size="sm"
						onclick={() =>
							toasts.success(t('page.settings.saved'), t('page.settings.preferenceApplied'))}
					>
						{t('page.settings.testSuccessToast')}
					</Button>
					<Button
						variant="outline"
						size="sm"
						onclick={() =>
							toasts.error(t('page.settings.blocked'), t('page.settings.retryMayBeRequired'))}
					>
						{t('page.settings.testErrorToast')}
					</Button>
				</div>
			</Card>
			<Card
				title={t('page.settings.accessibility')}
				description={t('page.settings.storedServerSide')}
			>
				<Switch
					checked={behavior.reduceMotion}
					label={t('page.settings.reduceMotion')}
					disabled={serverUnreachable}
					onchange={() => {
						behavior.reduceMotion = !behavior.reduceMotion;
					}}
				/>
				<p class="mt-2 text-caption text-muted-foreground">
					{t('page.settings.reduceMotionNote')}
				</p>
			</Card>
		</div>
	{/if}
</PageState>
