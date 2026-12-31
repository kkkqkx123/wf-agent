<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import {
		getLspSession,
		getLspStatus,
		postLspTrust,
		restartLspSession,
		type LspServerProbeInfo,
		type LspSessionInfo,
		type LspTrustAction,
	} from '#lib/services/lsp';
	import { retryLspForPath } from '#lib/ide/lsp-providers';
	import { t } from '#lib/i18n';

	interface Props {
		cursor?: { line: number; col: number } | null;
	}

	let { cursor = null }: Props = $props();

	const active = $derived(ide.active());
	const meta = $derived(ide.gitMetaFor(active?.conn));
	const counts = $derived(ide.gitCountsFor(active?.conn));
	const branch = $derived(counts?.branch || meta?.branch || '');
	const changes = $derived(
		counts ? counts.staged + counts.unstaged + counts.untracked + counts.conflicted : 0,
	);
	const directory = $derived(active ? ide.directoryOf(active.conn) : undefined);
	const busy = $derived(gitActions.busyFor(directory));
	const actionError = $derived(gitActions.errorFor(directory));

	const problems = $derived.by(() => {
		let errors = 0;
		let warnings = 0;
		for (const summary of ide.problems.values()) {
			errors += summary.errors;
			warnings += summary.warnings;
		}
		return { errors, warnings };
	});

	/** Indentation inferred from the active file: tabs win, otherwise the
	 * smallest common leading-space run is treated as one level. */
	const indent = $derived.by(() => {
		const content = active?.content ?? '';
		if (!content) return null;
		let tabLines = 0;
		let spaceLines = 0;
		const widths: number[] = [];
		for (const line of content.split('\n', 400)) {
			if (!line.trim()) continue;
			if (/^\t/.test(line)) {
				tabLines += 1;
				continue;
			}
			const match = /^( +)\S/.exec(line);
			if (match?.[1]) {
				spaceLines += 1;
				widths.push(match[1].length);
			}
			if (widths.length >= 80) break;
		}
		if (tabLines > spaceLines) return t('page.ide.statusIndentTabs');
		if (widths.length === 0) return null;
		const width = Math.min(8, Math.min(...widths));
		return t('page.ide.statusIndentSpaces', { count: width });
	});

	const lineEnding = $derived(active ? (active.content.includes('\r\n') ? 'CRLF' : 'LF') : null);

	// Language-server health for the active file's language:
	// binary probe plus pooled session, refreshed on file switch.
	let lspProbe = $state<LspServerProbeInfo | null>(null);
	let lspSession = $state<LspSessionInfo | null>(null);
	let lspStderr = $state<string | null>(null);
	let lspRestarting = $state(false);
	let trustPanelOpen = $state(false);
	let trustBusy = $state(false);
	let statusEpoch = 0;

	const trustState = $derived(
		lspProbe?.trust && !lspProbe.found
			? null
			: (lspProbe?.trust?.state ?? null),
	);
	const trustBlocked = $derived(
		trustState === 'approval_required' || trustState === 'ignored' || trustState === 'disabled',
	);

	async function refreshLspStatus(): Promise<void> {
		const current = active;
		const epoch = ++statusEpoch;
		if (!current) {
			lspProbe = null;
			lspSession = null;
			lspStderr = null;
			trustPanelOpen = false;
			return;
		}
		const status = await getLspStatus(current.conn || undefined).catch(() => null);
		if (epoch !== statusEpoch || !status) return;
		const probe =
			status.servers.find(
				(server) => server.enabled && server.language_ids.includes(current.language),
			) ??
			status.servers.find((server) => server.language_ids.includes(current.language)) ??
			null;
		lspProbe = probe;
		const session = probe
			? (status.sessions.find((candidate) => candidate.server_id === probe.server_id) ?? null)
			: null;
		lspSession = session;
		lspStderr = null;
		trustPanelOpen = false;
		if (session) {
			const detail = await getLspSession(session.id, current.conn || undefined).catch(
				() => null,
			);
			if (epoch === statusEpoch && detail) lspStderr = detail.stderr_tail ?? null;
		}
	}

	$effect(() => {
		void refreshLspStatus();
	});

	async function applyTrust(action: LspTrustAction): Promise<void> {
		const probe = lspProbe;
		const current = active;
		if (!probe || !current || trustBusy) return;
		trustBusy = true;
		try {
			const ok = await postLspTrust(probe.server_id, action, current.conn || undefined);
			if (ok) {
				trustPanelOpen = false;
				await refreshLspStatus();
				if (action === 'approve' || action === 'enable') {
					retryLspForPath(current.conn, current.language, current.path);
				}
			}
		} catch {
			// Status surfaces stay quiet; the next file switch refreshes.
		} finally {
			trustBusy = false;
		}
	}

	async function copyInstallCommand(): Promise<void> {
		const plan = lspProbe?.install;
		if (!plan) return;
		try {
			await navigator.clipboard.writeText(plan.command);
		} catch {
			// The command stays visible in the hint text when clipboard
			// access is unavailable.
		}
		ide.setTerminalOpen(true);
	}

	async function restartLsp(): Promise<void> {
		const session = lspSession;
		const current = active;
		if (!session || !current || lspRestarting) return;
		lspRestarting = true;
		try {
			await restartLspSession(session.id, current.conn || undefined);
		} catch {
			// Status surfaces stay quiet; the next file switch refreshes.
		} finally {
			lspRestarting = false;
		}
	}

	function openGit(): void {
		ide.setSidebarOpen(true);
		ide.sidebarView = 'git';
	}
</script>

<div
	class="flex h-6 shrink-0 select-none items-center gap-0.5 overflow-hidden border-t border-border bg-muted/40 px-1.5 text-micro text-muted-foreground"
	role="status"
	aria-label={t('page.ide.title')}
>
	{#if branch}
		<button
			type="button"
			class="flex h-full max-w-56 items-center gap-1 rounded-md px-1.5 hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
			title={t('page.ide.statusBranch', { branch })}
			onclick={openGit}
		>
			<Icon name="git-branch" size="xs" />
			<span class="truncate">{branch}</span>
			{#if meta && meta.ahead > 0}
				<span class="tabular-nums">↑{meta.ahead}</span>
			{/if}
			{#if meta && meta.behind > 0}
				<span class="tabular-nums">↓{meta.behind}</span>
			{/if}
		</button>
		<button
			type="button"
			class="flex h-full items-center rounded-md px-1.5 hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
			title={t('page.ide.statusOpenLog')}
			aria-pressed={ide.logOpen}
			onclick={() => (ide.logOpen ? ide.setLogOpen(false) : ide.openLog())}
		>
			<Icon name="history" size="xs" />
		</button>
	{/if}

	{#if changes > 0}
		<button
			type="button"
			class="flex h-full items-center gap-1 rounded-md px-1.5 hover:bg-[hsl(var(--state-hover))] hover:text-foreground"
			title={t('page.ide.statusOpenGit')}
			onclick={openGit}
		>
			<Icon name="git-commit" size="xs" />
			<span class="tabular-nums">{t('page.ide.statusChanges', { count: changes })}</span>
		</button>
	{/if}

	{#if busy}
		<span class="flex h-full items-center gap-1 px-1.5" title={busy}>
			<Icon name="loader" size="xs" class="animate-spin" />
			<span class="truncate">{t('page.ide.statusBusy', { action: busy })}</span>
		</span>
	{/if}
	{#if actionError}
		<button
			type="button"
			class="flex h-full items-center gap-1 px-1.5 text-destructive hover:text-foreground"
			title={actionError}
			onclick={openGit}
		>
			<Icon name="alert-circle" size="xs" />
		</button>
	{/if}

	<span class="flex-1"></span>

	{#if lspProbe && !lspProbe.found}
		<span
			class="flex h-full items-center gap-1 px-1.5 text-destructive"
			title={lspProbe.install?.status === 'needsFile'
				? t('page.ide.statusLspInstallNeedsFile', {
						package: lspProbe.install.needs_package ?? '',
					})
				: lspProbe.install?.status === 'missingTool'
					? t('page.ide.statusLspInstallMissingTool', { via: lspProbe.install.via })
					: lspProbe.install
						? t('page.ide.statusLspInstallHint', { command: lspProbe.install.command })
						: t('page.ide.statusLspMissing', { command: lspProbe.command })}
		>
			<Icon name="alert-circle" size="xs" />
			<span class="hidden truncate md:inline">{lspProbe.server_id}</span>
			{#if lspProbe.install?.status === 'available'}
				<button
					type="button"
					class="flex items-center rounded hover:text-foreground"
					title={t('page.ide.statusLspInstallRun')}
					onclick={() => void copyInstallCommand()}
				>
					<Icon name="terminal" size="xs" />
				</button>
			{/if}
			<button
				type="button"
				class="flex items-center rounded hover:text-foreground"
				title={t('page.ide.statusLspRecheck')}
				onclick={() => void refreshLspStatus()}
			>
				<Icon name="refresh" size="xs" />
			</button>
		</span>
	{:else if lspProbe && trustBlocked}
		<span class="relative flex h-full items-center gap-1 px-1.5 text-warning">
			<button
				type="button"
				class="flex items-center gap-1 rounded hover:text-foreground"
				title={trustState === 'disabled'
					? t('page.ide.statusLspTrustDisabled')
					: trustState === 'ignored'
						? t('page.ide.statusLspTrustIgnored')
						: t('page.ide.statusLspTrustApproval', { server: lspProbe.server_id })}
				aria-expanded={trustPanelOpen}
				onclick={() => (trustPanelOpen = !trustPanelOpen)}
			>
				<Icon name="alert-triangle" size="xs" />
				<span class="hidden truncate md:inline">{lspProbe.server_id}</span>
			</button>
			{#if trustPanelOpen}
				<div
					class="absolute right-0 bottom-full z-tooltip mb-1 w-72 rounded-md border border-border bg-popover p-2 text-left shadow-popover"
					role="dialog"
				>
					<p class="text-foreground">
						{trustState === 'disabled'
							? t('page.ide.statusLspTrustDisabled')
							: t('page.ide.statusLspTrustProject')}
					</p>
					{#if lspProbe.trust?.project_originated}
						<p class="mt-1 font-mono break-all">
							{lspProbe.command}
							{lspProbe.trust.args.join(' ')}
						</p>
						{#each Object.entries(lspProbe.trust.env) as [key, value] (key)}
							<p class="font-mono break-all">{key}={value}</p>
						{/each}
						<p class="mt-1 opacity-70">digest {lspProbe.trust.digest.slice(0, 12)}</p>
					{/if}
					<div class="mt-2 flex flex-wrap gap-1">
						{#if trustState === 'disabled'}
							<button
								type="button"
								class="rounded bg-primary px-1.5 py-0.5 text-primary-foreground disabled:opacity-50"
								disabled={trustBusy}
								onclick={() => void applyTrust('enable')}
							>
								{t('page.ide.statusLspTrustEnable')}
							</button>
						{:else}
							<button
								type="button"
								class="rounded bg-primary px-1.5 py-0.5 text-primary-foreground disabled:opacity-50"
								disabled={trustBusy}
								onclick={() => void applyTrust('approve')}
							>
								{t('page.ide.statusLspTrustApprove')}
							</button>
							<button
								type="button"
								class="rounded px-1.5 py-0.5 hover:bg-[hsl(var(--state-hover))] disabled:opacity-50"
								disabled={trustBusy}
								onclick={() => (trustPanelOpen = false)}
							>
								{t('page.ide.statusLspTrustNotNow')}
							</button>
							<button
								type="button"
								class="rounded px-1.5 py-0.5 hover:bg-[hsl(var(--state-hover))] disabled:opacity-50"
								disabled={trustBusy}
								onclick={() => void applyTrust('ignore')}
							>
								{t('page.ide.statusLspTrustIgnore')}
							</button>
							<button
								type="button"
								class="rounded px-1.5 py-0.5 text-destructive hover:bg-[hsl(var(--state-hover))] disabled:opacity-50"
								disabled={trustBusy}
								onclick={() => void applyTrust('disable')}
							>
								{t('page.ide.statusLspTrustDisable')}
							</button>
						{/if}
					</div>
				</div>
			{/if}
		</span>
	{:else if lspProbe && lspSession}
		<span
			class="flex h-full items-center gap-1 px-1.5"
			title={[
				lspStderr,
				t('page.ide.statusLspReady', {
					server: lspProbe.server_id,
					status: lspSession.status,
				}),
				lspSession.companion_reason ?? undefined,
			]
				.filter(Boolean)
				.join(' · ')}
		>
			<Icon
				name={lspSession.status === 'ready' ? 'check' : 'loader'}
				size="xs"
				class={lspSession.status === 'starting' ? 'animate-spin' : ''}
			/>
			<span class="hidden truncate md:inline">{lspSession.server_id}</span>
			<button
				type="button"
				class="flex items-center rounded hover:text-foreground disabled:opacity-50"
				title={t('page.ide.statusLspRestart')}
				disabled={lspRestarting}
				onclick={() => void restartLsp()}
			>
				<Icon name="refresh" size="xs" class={lspRestarting ? 'animate-spin' : ''} />
			</button>
		</span>
	{/if}

	{#if problems.errors > 0 || problems.warnings > 0}
		<span
			class="flex h-full items-center gap-1 px-1.5"
			title={t('page.ide.statusProblems', {
				errors: problems.errors,
				warnings: problems.warnings,
			})}
		>
			<Icon
				name={problems.errors > 0 ? 'alert-circle' : 'alert-triangle'}
				size="xs"
				class={problems.errors > 0 ? 'text-destructive' : 'text-warning'}
			/>
			<span class="tabular-nums">{problems.errors + problems.warnings}</span>
		</span>
	{/if}

	{#if cursor && active}
		<span class="hidden h-full items-center px-1.5 tabular-nums sm:flex">
			{t('page.ide.statusCursor', { line: cursor.line, column: cursor.col })}
		</span>
	{/if}
	{#if indent}
		<span class="hidden h-full items-center px-1.5 md:flex">{indent}</span>
	{/if}
	{#if lineEnding}
		<span class="hidden h-full items-center px-1.5 lg:flex">
			{t('page.ide.statusLineEnding', { value: lineEnding })}
		</span>
	{/if}
	{#if active}
		<span class="hidden h-full items-center px-1.5 lg:flex">
			{t('page.ide.statusEncoding', { value: 'UTF-8' })}
		</span>
		<span class="h-full items-center truncate px-1.5">{active.language}</span>
	{/if}

	<button
		type="button"
		class="flex h-full items-center rounded-md px-1.5 hover:bg-[hsl(var(--state-hover))] hover:text-foreground {ide.terminalOpen
			? 'text-foreground'
			: ''}"
		title={t('page.ide.statusToggleTerminal')}
		aria-pressed={ide.terminalOpen}
		onclick={() => ide.setTerminalOpen(!ide.terminalOpen)}
	>
		<Icon name="terminal" size="xs" />
	</button>
</div>
