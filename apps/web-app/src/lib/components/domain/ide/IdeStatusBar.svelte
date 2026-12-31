<script lang="ts">
	import Icon from '#lib/ui/icons/Icon.svelte';
	import { ide } from '#lib/stores/ide.svelte';
	import { gitActions } from '#lib/git/action-channel.svelte';
	import {
		getLspSession,
		getLspStatus,
		restartLspSession,
		type LspServerProbeInfo,
		type LspSessionInfo,
	} from '#lib/services/lsp';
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

	$effect(() => {
		const current = active;
		if (!current) {
			lspProbe = null;
			lspSession = null;
			lspStderr = null;
			return;
		}
		let cancelled = false;
		void getLspStatus(current.conn || undefined)
			.then((status) => {
				if (cancelled || !status) return;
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
				if (session) {
					void getLspSession(session.id, current.conn || undefined)
						.then((detail) => {
							if (!cancelled) lspStderr = detail.stderr_tail ?? null;
						})
						.catch(() => undefined);
				}
			})
			.catch(() => undefined);
		return () => {
			cancelled = true;
		};
	});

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
			title={t('page.ide.statusLspMissing', { command: lspProbe.command })}
		>
			<Icon name="alert-circle" size={12} />
			<span class="hidden truncate md:inline">{lspProbe.server_id}</span>
		</span>
	{:else if lspProbe && lspSession}
		<span
			class="flex h-full items-center gap-1 px-1.5"
			title={lspStderr ??
				t('page.ide.statusLspReady', { server: lspProbe.server_id, status: lspSession.status })}
		>
			<Icon
				name={lspSession.status === 'ready' ? 'check' : 'loader'}
				size={12}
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
				<Icon name="refresh" size={12} class={lspRestarting ? 'animate-spin' : ''} />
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
				size={12}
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
