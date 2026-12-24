<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import ConfirmButton from '#lib/ui/components/ConfirmButton.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { t } from '#lib/i18n';
	import { toasts } from '#lib/stores/toast.svelte';
	import {
		authenticateAcpAgent,
		createAcpDirectSession,
		deleteAcpAgent,
		deleteAcpDirectSession,
		fetchAcpAgents,
		probeAcpAgent,
		runAcpDirectTurn,
		upsertAcpAgent,
		type AcpAgentInfo,
		type AcpPromptOutcome,
	} from '#lib/services/acp';

	interface AgentForm {
		command: string;
		argsText: string;
		envText: string;
		url: string;
		headersText: string;
		trust: string;
		lifecycle: string;
		disabled: boolean;
	}

	function emptyForm(): AgentForm {
		return {
			command: '',
			argsText: '',
			envText: '{}',
			url: '',
			headersText: '{}',
			trust: 'unknown',
			lifecycle: 'lazy',
			disabled: false
		};
	}

	function formFromInfo(info: AcpAgentInfo): AgentForm {
		const config = (info.config ?? {}) as Record<string, unknown>;
		const env = (config.env ?? {}) as Record<string, string>;
		const headers = (config.headers ?? {}) as Record<string, unknown>;
		return {
			command: typeof config.command === 'string' ? config.command : '',
			argsText: Array.isArray(config.args) ? (config.args as string[]).join('\n') : '',
			envText: JSON.stringify(env, null, 2),
			url: typeof config.url === 'string' ? config.url : '',
			headersText: JSON.stringify(headers, null, 2),
			trust: typeof config.trust === 'string' ? config.trust : 'unknown',
			lifecycle: typeof config.lifecycle === 'string' ? config.lifecycle : 'lazy',
			disabled: config.disabled === true
		};
	}

	function parseJsonObject(text: string, label: string): Record<string, unknown> {
		const trimmed = text.trim();
		if (!trimmed) return {};
		const parsed: unknown = JSON.parse(trimmed);
		if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
			throw new Error(`${label} must be a JSON object`);
		}
		return parsed as Record<string, unknown>;
	}

	function configFromForm(form: AgentForm): Record<string, unknown> {
		const base: Record<string, unknown> = {
			trust: form.trust,
			lifecycle: form.lifecycle,
			disabled: form.disabled
		};
		if (form.url.trim()) {
			return { type: 'remote', ...base, url: form.url.trim(), headers: parseJsonObject(form.headersText, 'Headers') };
		}
		return {
			type: 'stdio',
			...base,
			command: form.command.trim(),
			args: form.argsText.split('\n').map((line) => line.trim()).filter(Boolean),
			env: parseJsonObject(form.envText, 'Environment')
		};
	}

	let agents = $state<AcpAgentInfo[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let probingId = $state<string | null>(null);
	let authenticatingKey = $state<string | null>(null);
	let prompts = $state<Record<string, string>>({});
	let sendingId = $state<string | null>(null);
	let outcomes = $state<Record<string, AcpPromptOutcome>>({});
	let modeSelections = $state<Record<string, string>>({});
	let configSelections = $state<Record<string, Record<string, string | boolean>>>({});
	let directSessions = $state<Record<string, string>>({});
	let editingId = $state<string | null>(null);
	let editForm = $state<AgentForm>(emptyForm());
	let newAgentId = $state('');
	let newForm = $state<AgentForm>(emptyForm());
	let savingKey = $state<string | null>(null);

	function messageOf(err: unknown): string {
		return err instanceof Error ? err.message : String(err);
	}

	function statusTone(status: string): 'neutral' | 'warning' {
		return status === 'connected' ? 'neutral' : 'warning';
	}

	function trustLabel(info: AcpAgentInfo): string {
		const configTrust =
			info.config && typeof info.config === 'object'
				? (info.config as { trust?: string }).trust
				: undefined;
		const trust = info.snapshot?.trust ?? configTrust;
		return trust === 'client_mediated'
			? t('page.settings.acpTrustClientMediated')
			: t('page.settings.acpTrustUnknown');
	}

	function sessionStorageKey(agentId: string): string {
		return `wf-acp-direct-session:${agentId}`;
	}

	function hydrateDirectSessions(infos: AcpAgentInfo[]): void {
		for (const info of infos) {
			if (!directSessions[info.agent_id]) {
				const stored = localStorage.getItem(sessionStorageKey(info.agent_id));
				if (stored) directSessions[info.agent_id] = stored;
			}
		}
	}

	function noticesOf(outcome: AcpPromptOutcome | undefined): string[] {
		if (!outcome?.raw_updates) return [];
		const kinds = ['plan', 'plan_update', 'plan_removed', 'notice', 'compaction_update', 'compaction_summary_chunk'];
		const notices: string[] = [];
		for (const update of outcome.raw_updates) {
			if (typeof update !== 'object' || update === null) continue;
			for (const kind of kinds) {
				const payload = (update as Record<string, unknown>)[kind];
				if (payload !== undefined) {
					notices.push(`${kind}: ${JSON.stringify(payload).slice(0, 300)}`);
					break;
				}
			}
			if (notices.length >= 5) break;
		}
		return notices;
	}

	async function load(): Promise<void> {
		loading = true;
		loadError = null;
		try {
			agents = await fetchAcpAgents();
			hydrateDirectSessions(agents);
		} catch (err) {
			loadError = messageOf(err);
			agents = [];
		} finally {
			loading = false;
		}
	}

	async function probe(agentId: string): Promise<void> {
		probingId = agentId;
		try {
			const snapshot = await probeAcpAgent(agentId);
			agents = agents.map((agent) =>
				agent.agent_id === agentId ? { ...agent, snapshot } : agent
			);
		} catch (err) {
			toasts.error(t('page.settings.acpProbeFailed'), messageOf(err));
		} finally {
			probingId = null;
		}
	}

	async function authenticate(agentId: string, methodId: string): Promise<void> {
		const key = `${agentId}:${methodId}`;
		authenticatingKey = key;
		try {
			const snapshot = await authenticateAcpAgent(agentId, methodId);
			agents = agents.map((agent) =>
				agent.agent_id === agentId ? { ...agent, snapshot, status: 'connected' } : agent
			);
		} catch (err) {
			toasts.error(t('page.settings.acpAuthFailed'), messageOf(err));
		} finally {
			authenticatingKey = null;
		}
	}

	async function ensureDirectSession(agentId: string): Promise<string> {
		const existing = directSessions[agentId];
		if (existing) return existing;
		const session = await createAcpDirectSession({ agent_id: agentId });
		directSessions[agentId] = session.session_id;
		localStorage.setItem(sessionStorageKey(agentId), session.session_id);
		return session.session_id;
	}

	async function resetDirectSession(agentId: string): Promise<void> {
		const existing = directSessions[agentId];
		if (existing) {
			try {
				await deleteAcpDirectSession(existing);
			} catch {
				// The server-side record expires with the process; local
				// reset must not be blocked by a stale id.
			}
		}
		delete directSessions[agentId];
		localStorage.removeItem(sessionStorageKey(agentId));
		delete outcomes[agentId];
	}

	async function send(agentId: string): Promise<void> {
		const prompt = (prompts[agentId] ?? '').trim();
		if (!prompt) return;
		sendingId = agentId;
		try {
			const sessionId = await ensureDirectSession(agentId);
			const previous = outcomes[agentId];
			const configOptions = configSelections[agentId] ?? {};
			outcomes[agentId] = await runAcpDirectTurn(sessionId, {
				prompt,
				mode: modeSelections[agentId] || previous?.current_mode || undefined,
				config_options: Object.keys(configOptions).length ? configOptions : undefined
			});
			await load();
		} catch (err) {
			toasts.error(t('page.settings.acpPromptFailed'), messageOf(err));
		} finally {
			sendingId = null;
		}
	}

	function openEdit(info: AcpAgentInfo): void {
		editingId = info.agent_id;
		editForm = formFromInfo(info);
	}

	async function saveEdit(agentId: string, form: AgentForm): Promise<void> {
		savingKey = agentId;
		try {
			await upsertAcpAgent(agentId, configFromForm(form));
			editingId = null;
			await load();
		} catch (err) {
			toasts.error(t('page.settings.acpSaveFailed'), messageOf(err));
		} finally {
			savingKey = null;
		}
	}

	async function createAgent(): Promise<void> {
		const id = newAgentId.trim();
		if (!id) return;
		savingKey = '__new__';
		try {
			await upsertAcpAgent(id, configFromForm(newForm));
			newAgentId = '';
			newForm = emptyForm();
			await load();
		} catch (err) {
			toasts.error(t('page.settings.acpSaveFailed'), messageOf(err));
		} finally {
			savingKey = null;
		}
	}

	async function removeAgent(agentId: string): Promise<void> {
		try {
			await deleteAcpAgent(agentId);
			await resetDirectSession(agentId);
			if (editingId === agentId) editingId = null;
			await load();
		} catch (err) {
			toasts.error(t('page.settings.acpDeleteFailed'), messageOf(err));
		}
	}

	onMount(() => {
		void load();
	});
</script>

{#snippet agentFields(form: AgentForm)}
	<div class="space-y-2">
		<Input label={t('page.settings.acpCommand')} bind:value={form.command} />
		<Textarea label={t('page.settings.acpArgs')} bind:value={form.argsText} rows={2} />
		<Textarea label={t('page.settings.acpEnv')} bind:value={form.envText} rows={3} />
		<Input label={t('page.settings.acpRemoteUrl')} bind:value={form.url} />
		<Textarea label={t('page.settings.acpHeaders')} bind:value={form.headersText} rows={2} />
		<div class="flex flex-wrap gap-2">
			<Select
				value={form.trust}
				options={[
					{ value: 'unknown', label: t('page.settings.acpTrustUnknown') },
					{ value: 'client_mediated', label: t('page.settings.acpTrustClientMediated') }
				]}
				placeholder={t('page.settings.acpTrust')}
				onchange={(value) => (form.trust = value)}
			/>
			<Select
				value={form.lifecycle}
				options={[
					{ value: 'lazy', label: 'lazy' },
					{ value: 'eager', label: 'eager' },
					{ value: 'keep-alive', label: 'keep-alive' }
				]}
				placeholder={t('page.settings.acpLifecycle')}
				onchange={(value) => (form.lifecycle = value)}
			/>
		</div>
		<Checkbox label="disabled" checked={form.disabled} onchange={(checked) => (form.disabled = checked)} />
	</div>
{/snippet}

<Card title={t('page.settings.acpAgents')} description={t('page.settings.acpAgentsDesc')}>
	{#if loading}
		<p class="text-caption text-muted-foreground">{t('common.loading')}</p>
	{:else if loadError}
		<p class="text-caption text-warning">{t('page.settings.acpLoadFailed')}: {loadError}</p>
	{:else}
		<div class="space-y-3">
			{#if agents.length === 0}
				<p class="text-caption text-muted-foreground">{t('page.settings.acpEmpty')}</p>
			{/if}
			{#each agents as agent (agent.agent_id)}
				<div class="space-y-2 rounded-md border border-border p-3">
					<div class="flex flex-wrap items-center gap-2">
						<span class="text-body font-medium">{agent.agent_id}</span>
						<Chip tone={statusTone(agent.status)}>{agent.status}</Chip>
						<Chip title={trustLabel(agent)}>{trustLabel(agent)}</Chip>
						{#if agent.snapshot?.supports_load_session}
							<Chip>{t('page.settings.acpSupportsLoad')}</Chip>
						{/if}
						{#if agent.snapshot?.auth_state}
							<Chip>{t('page.settings.acpAuthState', { state: agent.snapshot.auth_state })}</Chip>
						{/if}
						<span class="ml-auto flex flex-wrap gap-2">
							<Button
								variant="outline"
								size="sm"
								disabled={probingId === agent.agent_id}
								onclick={() => void probe(agent.agent_id)}
							>
								{probingId === agent.agent_id
									? t('page.settings.acpProbing')
									: t('page.settings.acpProbe')}
							</Button>
							<Button
								variant="outline"
								size="sm"
								onclick={() => openEdit(agent)}
							>
								{t('page.settings.acpEdit')}
							</Button>
							<ConfirmButton
								label={t('page.settings.acpDelete')}
								confirmLabel={t('page.settings.acpDelete')}
								cancelLabel={t('common.cancel')}
								variant="outline"
								size="sm"
								onconfirm={() => void removeAgent(agent.agent_id)}
							/>
						</span>
					</div>
					{#if agent.snapshot}
						<p class="text-caption text-muted-foreground">
							{agent.snapshot.agent_title ?? agent.snapshot.agent_name ?? agent.agent_id}
							{#if agent.snapshot.agent_version}
								· {agent.snapshot.agent_version}
							{/if}
							{#if agent.snapshot.auth_methods?.length}
								· {t('page.settings.acpAuthMethods', {
									count: agent.snapshot.auth_methods.length,
								})}
							{/if}
							{#if agent.snapshot.auth_accounts?.length}
								· {agent.snapshot.auth_accounts.join(', ')}
							{/if}
						</p>
						{#if agent.snapshot.auth_methods?.length}
							<div class="flex flex-wrap gap-2">
								{#each agent.snapshot.auth_methods as method (method.id)}
									<Button
										variant="outline"
										size="sm"
										disabled={authenticatingKey === `${agent.agent_id}:${method.id}`}
										onclick={() => void authenticate(agent.agent_id, method.id)}
									>
										{authenticatingKey === `${agent.agent_id}:${method.id}`
											? t('page.settings.acpAuthenticating')
											: `${t('page.settings.acpAuthenticate')}: ${method.name}`}
									</Button>
								{/each}
							</div>
						{/if}
					{/if}
					{#if editingId === agent.agent_id}
						{@render agentFields(editForm)}
						<div class="flex gap-2">
							<Button
								size="sm"
								disabled={savingKey === agent.agent_id}
								onclick={() => void saveEdit(agent.agent_id, editForm)}
							>
								{t('page.settings.acpSave')}
							</Button>
							<Button variant="ghost" size="sm" onclick={() => (editingId = null)}>
								{t('common.cancel')}
							</Button>
						</div>
					{/if}
					{#if outcomes[agent.agent_id]?.modes?.length}
						<Select
							value={modeSelections[agent.agent_id] ??
								outcomes[agent.agent_id]?.current_mode ??
								''}
							options={(outcomes[agent.agent_id]?.modes ?? []).map((mode) => ({
								value: mode.id,
								label: mode.name
							}))}
							placeholder={outcomes[agent.agent_id]?.modes?.find(
								(mode) => mode.id === outcomes[agent.agent_id]?.current_mode
							)?.name}
							onchange={(value) => (modeSelections[agent.agent_id] = value)}
						/>
					{/if}
					{#each outcomes[agent.agent_id]?.config_options ?? [] as option (option.id)}
						{#if option.kind.type === 'select'}
							<Select
								value={(configSelections[agent.agent_id]?.[option.id] as string) ??
									option.kind.current_value}
								options={option.kind.options.map((entry) => ({
									value: entry.value,
									label: entry.name
								}))}
								placeholder={option.name}
								onchange={(value) => {
									(configSelections[agent.agent_id] ??= {})[option.id] = value;
								}}
							/>
						{:else}
							<Checkbox
								label={option.name}
								checked={(configSelections[agent.agent_id]?.[option.id] as boolean) ??
									(option.kind.type === 'boolean'
										? option.kind.current_value
										: false)}
								onchange={(checked) => {
									(configSelections[agent.agent_id] ??= {})[option.id] = checked;
								}}
							/>
						{/if}
					{/each}
					<Textarea
						label={t('page.settings.acpPromptLabel')}
						placeholder={t('page.settings.acpPromptPlaceholder')}
						value={prompts[agent.agent_id] ?? ''}
						oninput={(event) => {
							prompts[agent.agent_id] = (event.currentTarget as HTMLTextAreaElement).value;
						}}
						rows={2}
					/>
					<div class="flex flex-wrap items-center gap-2">
						<Button
							size="sm"
							disabled={sendingId === agent.agent_id ||
								!(prompts[agent.agent_id] ?? '').trim()}
							onclick={() => void send(agent.agent_id)}
						>
							{sendingId === agent.agent_id
								? t('page.settings.acpSending')
								: t('page.settings.acpSend')}
						</Button>
						<Button
							variant="ghost"
							size="sm"
							disabled={!directSessions[agent.agent_id]}
							onclick={() => void resetDirectSession(agent.agent_id)}
						>
							{t('page.settings.acpNewSession')}
						</Button>
						{#if outcomes[agent.agent_id]}
							<span class="text-caption text-muted-foreground">
								{t('page.settings.acpSessionLabel')}: {outcomes[agent.agent_id].session_id} ·
								{outcomes[agent.agent_id].stop_reason}
								{#if outcomes[agent.agent_id]?.session_title}
									· {outcomes[agent.agent_id].session_title}
								{/if}
							</span>
						{/if}
					</div>
					{#if outcomes[agent.agent_id]?.text}
						<p class="text-body whitespace-pre-wrap">{outcomes[agent.agent_id].text}</p>
					{/if}
					{#if noticesOf(outcomes[agent.agent_id]).length}
						<div class="space-y-1">
							<p class="text-caption font-medium">{t('page.settings.acpPlanNotices')}</p>
							{#each noticesOf(outcomes[agent.agent_id]) as notice (notice)}
								<p class="text-caption text-muted-foreground">{notice}</p>
							{/each}
						</div>
					{/if}
				</div>
			{/each}
			<div class="space-y-2 rounded-md border border-border p-3">
				<p class="text-body font-medium">{t('page.settings.acpNewAgent')}</p>
				<Input label={t('page.settings.acpAgentId')} bind:value={newAgentId} />
				{@render agentFields(newForm)}
				<Button
					size="sm"
					disabled={!newAgentId.trim() || savingKey === '__new__'}
					onclick={() => void createAgent()}
				>
					{t('page.settings.acpCreate')}
				</Button>
			</div>
		</div>
	{/if}
</Card>
