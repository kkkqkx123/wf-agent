<script lang="ts">
	import { onMount } from 'svelte';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import Chip from '#lib/ui/components/Chip.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import { t } from '#lib/i18n';
	import { toasts } from '#lib/stores/toast.svelte';
	import {
		fetchAcpAgents,
		probeAcpAgent,
		promptAcpAgent,
		type AcpAgentInfo,
		type AcpPromptOutcome,
	} from '#lib/services/acp';

	let agents = $state<AcpAgentInfo[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let probingId = $state<string | null>(null);
	let prompts = $state<Record<string, string>>({});
	let sendingId = $state<string | null>(null);
	let outcomes = $state<Record<string, AcpPromptOutcome>>({});
	let modeSelections = $state<Record<string, string>>({});
	let configSelections = $state<Record<string, Record<string, string | boolean>>>({});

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

	async function load(): Promise<void> {
		loading = true;
		loadError = null;
		try {
			agents = await fetchAcpAgents();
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
			await probeAcpAgent(agentId);
			await load();
		} catch (err) {
			toasts.error(t('page.settings.acpProbeFailed'), messageOf(err));
		} finally {
			probingId = null;
		}
	}

	async function send(agentId: string): Promise<void> {
		const prompt = (prompts[agentId] ?? '').trim();
		if (!prompt) return;
		sendingId = agentId;
		try {
			const previous = outcomes[agentId];
			const configOptions = configSelections[agentId] ?? {};
			outcomes[agentId] = await promptAcpAgent(agentId, {
				prompt,
				// Continue the earlier direct session in place instead of
				// creating a fresh agent session on every send.
				session_id: previous?.session_id,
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

	onMount(() => {
		void load();
	});
</script>

<Card title={t('page.settings.acpAgents')} description={t('page.settings.acpAgentsDesc')}>
	{#if loading}
		<p class="text-caption text-muted-foreground">{t('common.loading')}</p>
	{:else if loadError}
		<p class="text-caption text-warning">{t('page.settings.acpLoadFailed')}: {loadError}</p>
	{:else if agents.length === 0}
		<p class="text-caption text-muted-foreground">{t('page.settings.acpEmpty')}</p>
	{:else}
		<div class="space-y-3">
			{#each agents as agent (agent.agent_id)}
				<div class="space-y-2 rounded-md border border-border p-3">
					<div class="flex flex-wrap items-center gap-2">
						<span class="text-body font-medium">{agent.agent_id}</span>
						<Chip tone={statusTone(agent.status)}>{agent.status}</Chip>
						<Chip title={trustLabel(agent)}>{trustLabel(agent)}</Chip>
						{#if agent.snapshot?.supports_load_session}
							<Chip>{t('page.settings.acpSupportsLoad')}</Chip>
						{/if}
						<span class="ml-auto">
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
						</p>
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
					<div class="flex items-center gap-2">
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
						{#if outcomes[agent.agent_id]}
							<span class="text-caption text-muted-foreground">
								{t('page.settings.acpSessionLabel')}: {outcomes[agent.agent_id].session_id} ·
								{outcomes[agent.agent_id].stop_reason}
							</span>
						{/if}
					</div>
					{#if outcomes[agent.agent_id]?.text}
						<p class="text-body whitespace-pre-wrap">{outcomes[agent.agent_id].text}</p>
					{/if}
				</div>
			{/each}
		</div>
	{/if}
</Card>
