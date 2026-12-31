<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Dialog from '#lib/ui/components/Dialog.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import IconButton from '#lib/ui/components/IconButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import { gitPrefs } from '#lib/stores/git-prefs.svelte';
	import { toasts } from '#lib/stores/toast.svelte';
	import type { ForgeProvider } from '#lib/git/links';
	import { clearSavedCredential, getGitDiagnostics, type GitDiagnostics } from '#lib/services/git';
	import { message, t } from '#lib/i18n';

	let forgeDomain = $state('');
	let forgeProvider = $state<ForgeProvider>('github');
	let diagnostics = $state<GitDiagnostics | null>(null);
	let diagnosticsLoading = $state(false);
	let diagnosticsError = $state<string | null>(null);
	let credentialHost = $state('');
	let credentialUsername = $state('');
	let credentialClearing = $state(false);
	let clearConfirmOpen = $state(false);

	async function loadDiagnostics(): Promise<void> {
		if (diagnosticsLoading) return;
		diagnosticsLoading = true;
		diagnosticsError = null;
		try {
			diagnostics = await getGitDiagnostics();
		} catch (e) {
			diagnosticsError = e instanceof Error ? e.message : String(e);
		} finally {
			diagnosticsLoading = false;
		}
	}

	onMount(() => {
		void loadDiagnostics();
	});

	async function confirmClearCredential(): Promise<void> {
		const host = credentialHost.trim();
		if (!host || credentialClearing) return;
		credentialClearing = true;
		try {
			await clearSavedCredential(host, credentialUsername);
			clearConfirmOpen = false;
			credentialHost = '';
			credentialUsername = '';
			toasts.success(t('page.settings.git.clearCredentialDone', { host }));
		} catch (e) {
			toasts.error(
				t('page.settings.git.clearCredentialFailed'),
				e instanceof Error ? e.message : String(e),
			);
		} finally {
			credentialClearing = false;
		}
	}

	const modeOptions = $derived([
		{ value: 'select', label: message('page.settings.git.modeSelect') },
		{ value: 'index', label: message('page.settings.git.modeIndex') },
	]);
	const worktreeOptions = $derived([
		{ value: 'ask', label: message('page.settings.git.worktreeAsk') },
		{ value: 'connection', label: message('page.settings.git.worktreeConnection') },
		{ value: 'replace', label: message('page.settings.git.worktreeReplace') },
	]);
	const pullOptions = $derived([
		{ value: 'default', label: message('page.settings.git.pullDefault') },
		{ value: 'merge', label: message('page.settings.git.pullMerge') },
		{ value: 'rebase', label: message('page.settings.git.pullRebase') },
		{ value: 'ff-only', label: message('page.settings.git.pullFfOnly') },
	]);
	const intervalOptions = $derived([
		{ value: '5', label: message('page.settings.git.interval5') },
		{ value: '10', label: message('page.settings.git.interval10') },
		{ value: '15', label: message('page.settings.git.interval15') },
		{ value: '30', label: message('page.settings.git.interval30') },
	]);
	const providerOptions = [
		{ value: 'github', label: message('page.settings.git.providerGithub') },
		{ value: 'gitlab', label: message('page.settings.git.providerGitlab') },
		{ value: 'bitbucket', label: message('page.settings.git.providerBitbucket') },
		{ value: 'gitea', label: message('page.settings.git.providerGitea') },
	];

	function toggle(
		key:
			| 'showLineCounts'
			| 'commitTreeDefault'
			| 'showRecentCommits'
			| 'logAllBranches'
			| 'confirmPush'
			| 'confirmCommitAll'
			| 'inlineBlame'
			| 'blameColumn'
			| 'aiCommitMessage'
			| 'autoFetch',
		value: boolean,
	): void {
		gitPrefs[key] = value;
		gitPrefs.persist();
	}

	function setMode(value: string): void {
		gitPrefs.defaultMode = value === 'index' ? 'index' : 'select';
		gitPrefs.persist();
	}

	function setWorktreeOpen(value: string): void {
		gitPrefs.worktreeOpen = value === 'connection' || value === 'replace' ? value : 'ask';
		gitPrefs.persist();
	}

	function setPullDefault(value: string): void {
		gitPrefs.pullDefault =
			value === 'merge' || value === 'rebase' || value === 'ff-only' ? value : 'default';
		gitPrefs.persist();
	}

	function setInterval(value: string): void {
		const next = Number(value);
		if (next === 5 || next === 10 || next === 15 || next === 30) {
			gitPrefs.autoFetchIntervalMin = next;
			gitPrefs.persist();
		}
	}

	function setScanDepth(raw: string): void {
		const value = Number(raw);
		if (!Number.isFinite(value)) return;
		gitPrefs.scanDepth = Math.min(5, Math.max(0, Math.round(value)));
		gitPrefs.persist();
	}

	function addForge(): void {
		const domain = forgeDomain.trim().toLowerCase();
		if (!domain) return;
		gitPrefs.setForgeMapping(domain, forgeProvider);
		forgeDomain = '';
	}

	function providerLabel(provider: ForgeProvider): string {
		return t(
			`page.settings.git.provider${provider[0]!.toUpperCase()}${provider.slice(1)}` as never,
		);
	}
</script>

<div class="space-y-3">
	<Card
		title={t('page.settings.git.displayTitle')}
		description={t('page.settings.git.displayDesc')}
	>
		<div class="space-y-2">
			<Switch
				checked={gitPrefs.showLineCounts}
				label={t('page.settings.git.showLineCounts')}
				onchange={(value) => toggle('showLineCounts', value)}
			/>
			<Switch
				checked={gitPrefs.commitTreeDefault}
				label={t('page.settings.git.commitTreeDefault')}
				onchange={(value) => toggle('commitTreeDefault', value)}
			/>
			<Switch
				checked={gitPrefs.showRecentCommits}
				label={t('page.settings.git.showRecentCommits')}
				onchange={(value) => toggle('showRecentCommits', value)}
			/>
			<Switch
				checked={gitPrefs.logAllBranches}
				label={t('page.settings.git.logAllBranches')}
				onchange={(value) => toggle('logAllBranches', value)}
			/>
			<Switch
				checked={gitPrefs.inlineBlame}
				label={t('page.settings.git.inlineBlame')}
				onchange={(value) => toggle('inlineBlame', value)}
			/>
			<Switch
				checked={gitPrefs.blameColumn}
				label={t('page.settings.git.blameColumn')}
				onchange={(value) => toggle('blameColumn', value)}
			/>
			<Switch
				checked={gitPrefs.aiCommitMessage}
				label={t('page.settings.git.aiCommitMessage')}
				onchange={(value) => toggle('aiCommitMessage', value)}
			/>
			<div class="grid gap-2 sm:grid-cols-2">
				<Select
					label={t('page.settings.git.defaultMode')}
					value={gitPrefs.defaultMode}
					options={modeOptions}
					size="sm"
					onchange={setMode}
				/>
			</div>
		</div>
	</Card>

	<Card
		title={t('page.settings.git.behaviorTitle')}
		description={t('page.settings.git.behaviorDesc')}
	>
		<div class="space-y-2">
			<Switch
				checked={gitPrefs.confirmPush}
				label={t('page.settings.git.confirmPush')}
				onchange={(value) => toggle('confirmPush', value)}
			/>
			<Switch
				checked={gitPrefs.confirmCommitAll}
				label={t('page.settings.git.confirmCommitAll')}
				onchange={(value) => toggle('confirmCommitAll', value)}
			/>
			<div class="grid gap-2 sm:grid-cols-3">
				<Select
					label={t('page.settings.git.worktreeOpen')}
					value={gitPrefs.worktreeOpen}
					options={worktreeOptions}
					size="sm"
					onchange={setWorktreeOpen}
				/>
				<Select
					label={t('page.settings.git.pullDefault')}
					value={gitPrefs.pullDefault}
					options={pullOptions}
					size="sm"
					onchange={setPullDefault}
				/>
				<Input
					label={t('page.settings.git.scanDepth')}
					size="sm"
					inputmode="numeric"
					value={String(gitPrefs.scanDepth)}
					oninput={(event) => setScanDepth((event.currentTarget as HTMLInputElement).value)}
				/>
			</div>
		</div>
	</Card>

	<Card
		title={t('page.settings.git.networkTitle')}
		description={t('page.settings.git.networkDesc')}
	>
		<div class="space-y-2">
			<Switch
				checked={gitPrefs.autoFetch}
				label={t('page.settings.git.autoFetch')}
				onchange={(value) => toggle('autoFetch', value)}
			/>
			<Select
				label={t('page.settings.git.autoFetchInterval')}
				value={String(gitPrefs.autoFetchIntervalMin)}
				options={intervalOptions}
				size="sm"
				class="max-w-xs"
				onchange={setInterval}
			/>
		</div>
	</Card>

	<Card title={t('page.settings.git.forgesTitle')} description={t('page.settings.git.forgesDesc')}>
		<div class="space-y-2">
			{#each gitPrefs.forgeMappings as mapping (mapping.domain)}
				<div class="flex items-center gap-2 rounded-md border border-border px-2 py-1">
					<Icon name="external-link" size="xs" class="shrink-0 text-muted-foreground" />
					<span class="min-w-0 flex-1 truncate text-caption">{mapping.domain}</span>
					<span class="text-micro text-muted-foreground">{providerLabel(mapping.provider)}</span>
					<IconButton
						icon="trash"
						label={t('page.settings.git.removeForge', { domain: mapping.domain })}
						compact
						iconSize="sm"
						onclick={() => gitPrefs.removeForgeMapping(mapping.domain)}
					/>
				</div>
			{/each}
			<div class="flex flex-wrap items-end gap-2">
				<Input
					label={t('page.settings.git.forgeDomain')}
					size="sm"
					value={forgeDomain}
					placeholder="git.example.com"
					class="min-w-48 flex-1"
					oninput={(event) => (forgeDomain = (event.currentTarget as HTMLInputElement).value)}
				/>
				<Select
					label={t('page.settings.git.forgeProvider')}
					value={forgeProvider}
					options={providerOptions}
					size="sm"
					class="w-40"
					onchange={(value) => (forgeProvider = value as ForgeProvider)}
				/>
				<Button size="sm" variant="outline" disabled={!forgeDomain.trim()} onclick={addForge}>
					{t('page.settings.git.addForge')}
				</Button>
			</div>
		</div>
	</Card>

	<Card title={t('page.settings.git.serverTitle')} description={t('page.settings.git.serverDesc')}>
		<div class="space-y-3">
			<div class="flex items-center justify-between gap-2">
				<p class="text-caption text-muted-foreground">{t('page.settings.git.serverNote')}</p>
				<Button
					size="sm"
					variant="outline"
					disabled={diagnosticsLoading}
					onclick={() => void loadDiagnostics()}
				>
					{diagnosticsLoading ? t('common.loading') : t('page.settings.git.refreshDiagnostics')}
				</Button>
			</div>
			{#if diagnosticsError}
				<p class="break-words text-caption text-destructive">{diagnosticsError}</p>
			{/if}
			{#if diagnostics}
				<div class="space-y-1 rounded-md border border-border px-2 py-1.5 text-caption">
					<div class="flex flex-wrap items-center gap-x-3 gap-y-1">
						<span class="text-muted-foreground">{t('page.settings.git.gitProgram')}</span>
						<span class="font-mono">{diagnostics.program || 'git'}</span>
					</div>
					<div class="flex flex-wrap items-center gap-x-3 gap-y-1">
						<span class="text-muted-foreground">{t('page.settings.git.gitVersion')}</span>
						<span class="font-mono">{diagnostics.version ?? '—'}</span>
						<span class="text-micro text-muted-foreground">
							{t('page.settings.git.gitMinVersion', { version: diagnostics.minVersion })}
						</span>
						{#if diagnostics.programError}
							<span class="break-words text-destructive">{diagnostics.programError}</span>
						{:else if !diagnostics.meetsMinimum}
							<span class="text-warning">{t('page.settings.git.gitVersionLow')}</span>
						{:else}
							<span class="text-success">{t('page.settings.git.gitVersionOk')}</span>
						{/if}
					</div>
				</div>

				<div class="space-y-1">
					<p class="text-caption font-medium">{t('page.settings.git.riskTitle')}</p>
					{#if diagnostics.repository}
						<p class="text-micro text-muted-foreground">
							{t('page.settings.git.riskFingerprint', {
								fingerprint: diagnostics.repository.fingerprint,
							})}
						</p>
						{#if diagnostics.repository.items.length === 0}
							<p class="text-caption text-muted-foreground">
								{t('page.settings.git.riskEmpty')}
							</p>
						{:else}
							<div class="space-y-1">
								{#each diagnostics.repository.items as item (`${item.kind}:${item.key}`)}
									<div class="flex items-start gap-2 rounded-md border border-border px-2 py-1">
										<span class="shrink-0 text-micro text-muted-foreground">{item.kind}</span>
										<span class="min-w-0 flex-1 break-all font-mono text-caption">{item.key}</span>
										<span
											class="max-w-48 shrink-0 truncate text-micro text-muted-foreground"
											title={item.value}
										>
											{item.value}
										</span>
									</div>
								{/each}
							</div>
						{/if}
					{:else}
						<p class="text-caption text-muted-foreground">{t('page.settings.git.riskNoRepo')}</p>
					{/if}
				</div>

				<div class="space-y-1">
					<p class="text-caption font-medium">{t('page.settings.git.credentialHelpersTitle')}</p>
					{#if diagnostics.credentialHelpers.length === 0}
						<p class="text-caption text-muted-foreground">
							{t('page.settings.git.credentialNoHelpers')}
						</p>
					{:else}
						<div class="space-y-1">
							{#each diagnostics.credentialHelpers as helper, index (`${helper.origin}:${index}`)}
								<div
									class="flex items-start gap-2 rounded-md border border-border px-2 py-1 text-caption"
								>
									<span class="min-w-0 flex-1 break-all font-mono">{helper.helper}</span>
									{#if helper.origin}
										<span class="shrink-0 text-micro text-muted-foreground">{helper.origin}</span>
									{/if}
								</div>
							{/each}
						</div>
					{/if}
					<div class="flex flex-wrap items-end gap-2">
						<Input
							label={t('page.settings.git.credentialHost')}
							size="sm"
							value={credentialHost}
							placeholder="git.example.com"
							class="min-w-48 flex-1"
							oninput={(event) =>
								(credentialHost = (event.currentTarget as HTMLInputElement).value)}
						/>
						<Input
							label={t('page.settings.git.credentialUsername')}
							size="sm"
							value={credentialUsername}
							class="w-40"
							oninput={(event) =>
								(credentialUsername = (event.currentTarget as HTMLInputElement).value)}
						/>
						<Button
							size="sm"
							variant="outline"
							disabled={!credentialHost.trim() || credentialClearing}
							onclick={() => (clearConfirmOpen = true)}
						>
							{t('page.settings.git.clearCredential')}
						</Button>
					</div>
				</div>
			{/if}
		</div>
	</Card>
</div>

<Dialog
	open={clearConfirmOpen}
	title={t('page.settings.git.clearCredentialTitle')}
	description={t('page.settings.git.clearCredentialDesc', { host: credentialHost.trim() })}
	onclose={() => (clearConfirmOpen = false)}
>
	<div></div>
	{#snippet footer()}
		<Button size="sm" variant="ghost" onclick={() => (clearConfirmOpen = false)}>
			{t('common.cancel')}
		</Button>
		<Button
			size="sm"
			variant="destructive"
			disabled={credentialClearing}
			onclick={() => void confirmClearCredential()}
		>
			{t('page.settings.git.clearCredentialConfirm')}
		</Button>
	{/snippet}
</Dialog>
