<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import Button from '#lib/ui/components/Button.svelte';
	import Card from '#lib/ui/components/Card.svelte';
	import ErrorState from '#lib/ui/components/ErrorState.svelte';
	import Icon from '#lib/ui/icons/Icon.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Input from '#lib/ui/components/Input.svelte';
	import Skeleton from '#lib/ui/components/Skeleton.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import JsonViewer from '#lib/ui/components/JsonViewer.svelte';
	import { listWorkflows } from '#lib/services/workflows';
	import { listTemplates } from '#lib/services/templates';
	import { listModelProfiles } from '#lib/services/resources';
	import { listDefinitionVersions } from '#lib/services/definitions';
	import {
		assertConversationSeed,
		assertRuntimeOptions,
		getWorkflowInputStrict,
		getWorkflowVariables,
		parseFileScopeText,
		parseWorkflowInputText,
		runDefinition,
		validateWorkflowInput,
		type RunnableKind,
		type WorkflowRuntimeOptions,
		type WorkflowVariableDefinition,
	} from '#lib/services/run';
	import { toasts } from '#lib/stores/toast.svelte';
	import { t } from '#lib/i18n';

	/** One definition that can be started as a run. */
	interface RunnableDefinition {
		kind: RunnableKind;
		id: string;
		name: string;
	}

	interface Props {
		/** Called once a run has started, with the execution it produced. */
		onstarted?: (executionId: string) => void;
		/** Deep-link preselection from a definition page (`kind:id`). */
		initialDefinition?: string | null;
		/** Pinned workflow version carried by the deep link. */
		initialVersion?: string | null;
	}

	let { onstarted, initialDefinition = null, initialVersion = null }: Props = $props();

	let definitions = $state<RunnableDefinition[]>([]);
	let modelOptions = $state<{ value: string; label: string }[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let selected = $state('');
	let message = $state('');
	let model = $state('');
	let input = $state('');
	let version = $state('');
	let versions = $state<{ value: string; label: string }[]>([]);
	let versionsLoading = $state(false);
	let fileScope = $state('');
	let fileScopeError = $state<string | null>(null);
	let inputError = $state<string | null>(null);
	let inputVariables = $state<WorkflowVariableDefinition[]>([]);
	let inputStrict = $state(false);
	let inputLoadedId = $state('');
	let debugRun = $state(false);
	let runtimeError = $state<string | null>(null);
	let maxSteps = $state('');
	let timeoutMs = $state('');
	let maxExecutionTimeMs = $state('');
	let enableCheckpoints = $state('');
	let nodeTimeoutMs = $state('');
	let maxPauseDurationMs = $state('');
	let maxNavigationMultiplier = $state('');
	let loopMaxIterationsCap = $state('');
	let maxIterations = $state('');
	let tokenLimit = $state('');
	let conversationSeed = $state('');
	let conversationSeedError = $state<string | null>(null);
	let starting = $state(false);

	// Execution type and definition are two layers: the type picks the
	// executor, the definition picks what it runs. Deep links preselect
	// both so definition pages land on a ready-to-start workbench.
	let executionType = $state('workflow');

	const executionTypeOptions = $derived([
		{ value: 'workflow', label: t('page.executions.engineWorkflow') },
		{ value: 'agent', label: t('page.executions.engineAgent') },
	]);

	const filteredDefinitions = $derived(
		definitions.filter((definition) => definition.kind === executionType),
	);

	const options = $derived(
		filteredDefinitions.map((definition) => ({
			value: `${definition.kind}:${definition.id}`,
			label: `${definition.name} · ${definition.kind}`,
		})),
	);

	const selectedDefinition = $derived(
		definitions.find((definition) => `${definition.kind}:${definition.id}` === selected) ?? null,
	);

	/** Parsed workflow input preview: a JSON object when the text parses, otherwise the shape error. */
	const parsedInputPreview = $derived.by((): { value: unknown; error: string | null } => {
		const trimmed = input.trim();
		if (trimmed === '') return { value: null, error: null };
		try {
			return { value: parseWorkflowInputText(input), error: null };
		} catch (e) {
			return {
				value: trimmed,
				error: e instanceof Error ? e.message : 'Workflow input must be a JSON object or empty.',
			};
		}
	});

	const parsedFileScope = $derived.by(() => {
		try {
			return parseFileScopeText(fileScope);
		} catch {
			return null;
		}
	});

	function parseRuntimeNumber(text: string): number | null {
		const trimmed = text.trim();
		if (trimmed === '') return null;
		const value = Number(trimmed);
		if (!Number.isFinite(value)) throw new Error('Runtime fields must be numbers or empty.');
		return value;
	}

	function buildRuntimeOptions(): WorkflowRuntimeOptions | null {
		const options: WorkflowRuntimeOptions = {
			maxSteps: parseRuntimeNumber(maxSteps),
			timeoutMs: parseRuntimeNumber(timeoutMs),
			maxExecutionTimeMs: parseRuntimeNumber(maxExecutionTimeMs),
			enableCheckpoints:
				enableCheckpoints === ''
					? null
					: enableCheckpoints === 'true'
						? true
						: enableCheckpoints === 'false'
							? false
							: (() => {
									throw new Error('Checkpoints must be on, off, or empty.');
								})(),
			nodeTimeoutMs: parseRuntimeNumber(nodeTimeoutMs),
			maxPauseDurationMs: parseRuntimeNumber(maxPauseDurationMs),
			maxNavigationMultiplier: parseRuntimeNumber(maxNavigationMultiplier),
			loopMaxIterationsCap: parseRuntimeNumber(loopMaxIterationsCap),
		};
		const hasValue = Object.values(options).some((value) => value !== null);
		if (!hasValue) return null;
		return assertRuntimeOptions(options) ?? null;
	}

	function resetRuntime(): void {
		maxSteps = '';
		timeoutMs = '';
		maxExecutionTimeMs = '';
		enableCheckpoints = '';
		nodeTimeoutMs = '';
		maxPauseDurationMs = '';
		maxNavigationMultiplier = '';
		loopMaxIterationsCap = '';
		runtimeError = null;
	}

	function validateJsonFields(): boolean {
		fileScopeError = null;
		conversationSeedError = null;
		inputError = null;
		let valid = true;
		try {
			parseWorkflowInputText(input);
		} catch (e) {
			inputError =
				e instanceof Error ? e.message : 'Workflow input must be a JSON object or empty.';
			valid = false;
		}
		if (fileScope.trim() !== '') {
			try {
				parseFileScopeText(fileScope);
			} catch (e) {
				fileScopeError =
					e instanceof Error ? e.message : 'File scope must be a JSON object or empty.';
				valid = false;
			}
		}
		if (conversationSeed.trim() !== '') {
			try {
				assertConversationSeed(JSON.parse(conversationSeed) as unknown);
			} catch (e) {
				conversationSeedError =
					e instanceof Error ? e.message : 'Conversation seed must be a JSON array or empty.';
				valid = false;
			}
		}
		return valid;
	}

	async function loadDefinitions(): Promise<void> {
		loading = true;
		loadError = null;
		try {
			const [workflows, agents, profiles] = await Promise.all([
				listWorkflows({ limit: 200 }),
				listTemplates({ kind: 'agent' }),
				listModelProfiles(),
			]);
			modelOptions = profiles.map((profile) => ({
				value: profile.model,
				label: profile.name || profile.model,
			}));
			const preferred = profiles.find((profile) => profile.isDefault) ?? profiles[0];
			if (!model && preferred) model = preferred.model;
			definitions = [
				...workflows.items.map((workflow) => ({
					kind: 'workflow' as const,
					id: workflow.id,
					name: workflow.name,
				})),
				...agents.map((agent) => ({
					kind: 'agent' as const,
					id: agent.id,
					name: agent.name,
				})),
			];
			if (!selected && definitions.length > 0) {
				const preselected =
					initialDefinition &&
					definitions.some(
						(definition) => `${definition.kind}:${definition.id}` === initialDefinition,
					)
						? initialDefinition
						: `${definitions[0].kind}:${definitions[0].id}`;
				selected = preselected;
				const preselectedKind = preselected.split(':')[0];
				if (preselectedKind === 'agent' || preselectedKind === 'workflow') {
					executionType = preselectedKind;
				}
			}
		} catch (e) {
			loadError = e instanceof Error ? e.message : t('page.executions.taskLoadFailed');
		} finally {
			loading = false;
		}
	}

	async function loadVersions(definitionId: string): Promise<void> {
		versions = [];
		if (!definitionId) return;
		versionsLoading = true;
		try {
			const rows = await listDefinitionVersions('workflow', definitionId);
			versions = [
				{ value: '', label: t('page.executions.latestVersion') },
				...rows.map((row) => ({
					value: row.version,
					label: row.current
						? t('page.executions.currentVersion', { version: row.version })
						: row.version,
				})),
			];
		} catch {
			versions = [{ value: '', label: t('page.executions.latestVersion') }];
		} finally {
			versionsLoading = false;
		}
	}

	$effect(() => {
		if (selectedDefinition?.kind !== 'workflow') return;
		void loadVersions(selectedDefinition.id);
	});

	/** Declared input variables for the selected workflow. Switching
	 * definitions clears the stale declaration first so the text is never
	 * validated against the previous workflow; fetch failures clear it so
	 * the server stays the authoritative gate. */
	async function loadInputVariables(definitionId: string): Promise<void> {
		const id = definitionId.trim();
		if (!id) {
			inputVariables = [];
			inputStrict = false;
			inputLoadedId = '';
			return;
		}
		if (inputLoadedId !== '' && inputLoadedId !== id) {
			inputVariables = [];
			inputStrict = false;
		}
		try {
			const [variables, strict] = await Promise.all([
				getWorkflowVariables(id),
				getWorkflowInputStrict(id),
			]);
			if (selectedDefinition?.id !== id) return;
			inputVariables = variables;
			inputStrict = strict;
			inputLoadedId = id;
		} catch {
			if (selectedDefinition?.id !== id) return;
			inputVariables = [];
			inputStrict = false;
			inputLoadedId = '';
		}
	}

	$effect(() => {
		if (selectedDefinition?.kind !== 'workflow') return;
		void loadInputVariables(selectedDefinition.id);
	});

	/** Semantic issues of the parsed input against the loaded declaration.
	 * Shape failures already surface through the preview error, so only
	 * successfully parsed objects reach the declaration check. */
	const inputIssues = $derived.by((): string[] => {
		if (selectedDefinition?.kind !== 'workflow') return [];
		if (selectedDefinition.id !== inputLoadedId) return [];
		let parsed: Record<string, unknown>;
		try {
			parsed = (parseWorkflowInputText(input) ?? {}) as Record<string, unknown>;
		} catch {
			return [];
		}
		return validateWorkflowInput(parsed, inputVariables, inputStrict);
	});

	async function start(): Promise<void> {
		const definition = selectedDefinition;
		if (!definition || starting) return;
		if (!validateJsonFields()) {
			if (inputError) toasts.error(inputError);
			if (fileScopeError) toasts.error(fileScopeError);
			if (conversationSeedError) toasts.error(conversationSeedError);
			return;
		}
		if (definition.kind === 'workflow' && inputIssues.length > 0) {
			toasts.error(inputIssues.join('; '));
			return;
		}
		if (definition.kind === 'agent' && message.trim() === '') {
			toasts.error(t('page.executions.taskMessageRequired'));
			return;
		}
		if (definition.kind === 'agent' && model === '') {
			toasts.error(t('page.executions.taskModelRequired'));
			return;
		}
		starting = true;
		try {
			const parsedMaxIterations = maxIterations.trim() === '' ? null : Number(maxIterations);
			const parsedTokenLimit = tokenLimit.trim() === '' ? null : Number(tokenLimit);
			const parsedConversation =
				conversationSeed.trim() === ''
					? []
					: assertConversationSeed(JSON.parse(conversationSeed) as unknown);
			if (
				(parsedMaxIterations !== null && !Number.isFinite(parsedMaxIterations)) ||
				(parsedTokenLimit !== null && !Number.isFinite(parsedTokenLimit))
			) {
				toasts.error('Budget fields must be numbers or empty.');
				return;
			}
			const debugWorkflow = definition.kind === 'workflow' && debugRun;
			let runtimeOptions: WorkflowRuntimeOptions | null = null;
			if (definition.kind === 'workflow') {
				try {
					runtimeOptions = buildRuntimeOptions();
				} catch (e) {
					runtimeError =
						e instanceof Error ? e.message : 'Runtime fields must be numbers or empty.';
					toasts.error(runtimeError);
					return;
				}
			}
			const executionId =
				definition.kind === 'workflow'
					? await runDefinition('workflow', definition.id, {
							input: parseWorkflowInputText(input),
							version: version.trim() === '' ? null : version.trim(),
							fileScope: parsedFileScope,
							options: runtimeOptions,
							debug: debugWorkflow ? true : null,
						})
					: await runDefinition('agent', definition.id, {
							message: message.trim(),
							model,
							fileScope: parsedFileScope,
							conversation: parsedConversation,
							maxIterations: parsedMaxIterations,
							tokenLimit: parsedTokenLimit,
						});
			toasts.success(
				debugWorkflow
					? `${t('page.executions.taskStarted')} (debug run)`
					: t('page.executions.taskStarted'),
				executionId,
			);
			if (onstarted) {
				onstarted(executionId);
				return;
			}
			await goto(resolve('/executions/[id]', { id: executionId }));
		} catch (e) {
			toasts.error(
				t('page.executions.taskStartFailed'),
				e instanceof Error ? e.message : undefined,
			);
		} finally {
			starting = false;
		}
	}

	onMount(() => {
		if (initialVersion) version = initialVersion;
		void loadDefinitions();
	});
</script>

<Card title={t('page.executions.taskTitle')}>
	{#if loading}
		<Skeleton lines={4} />
	{:else if loadError}
		<ErrorState
			title={t('page.executions.taskLoadFailed')}
			description={loadError}
			onretry={() => void loadDefinitions()}
		/>
	{:else if definitions.length === 0}
		<p class="text-caption text-muted-foreground">
			{t('page.executions.taskNoDefinitions')}
		</p>
	{:else}
		<div class="space-y-3">
			<Select
				bind:value={executionType}
				options={executionTypeOptions}
				label={t('page.executions.executionType')}
				onchange={() => {
					const first = filteredDefinitions[0];
					selected = first ? `${first.kind}:${first.id}` : '';
				}}
			/>
			<Select
				bind:value={selected}
				{options}
				label={t('page.executions.taskDefinition')}
				onchange={() => undefined}
			/>
			{#if filteredDefinitions.length === 0}
				<p class="text-caption text-muted-foreground">
					No {executionType} definitions available.
				</p>
			{:else if selectedDefinition?.kind === 'workflow'}
				<Select
					bind:value={version}
					options={versions.length > 0
						? versions
						: [{ value: '', label: t('page.executions.latestVersion') }]}
					label={t('page.executions.versionLabel')}
					placeholder={versionsLoading
						? t('page.executions.loadingVersions')
						: t('page.executions.emptyRunsCurrentDefinition')}
					disabled={versionsLoading}
					onchange={() => undefined}
				/>
				<Textarea
					bind:value={input}
					label={t('page.executions.taskInput')}
					placeholder={t('page.executions.taskInputPlaceholder')}
				/>
				{#if inputError}
					<p class="text-micro text-destructive">{inputError}</p>
				{/if}
				{#if input.trim() !== ''}
					{#if parsedInputPreview.error}
						<p class="text-micro text-destructive">{parsedInputPreview.error}</p>
					{:else}
						<div class="rounded-md border border-border bg-muted/40 p-2">
							<p class="mb-1 text-micro text-muted-foreground">
								{t('page.executions.inputPreview')}
							</p>
							<JsonViewer value={parsedInputPreview.value} collapsed />
						</div>
					{/if}
				{/if}
				{#if inputIssues.length > 0}
					<ul
						class="space-y-1 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1.5"
					>
						{#each inputIssues as issue (issue)}
							<li class="text-micro text-destructive">{issue}</li>
						{/each}
					</ul>
				{/if}
				<Textarea
					bind:value={fileScope}
					label={t('page.executions.fileScopeJsonOptional')}
					placeholder={t('common.optionalJsonFileScope')}
				/>
				{#if fileScopeError}
					<p class="text-micro text-destructive">{fileScopeError}</p>
				{/if}
				<details class="rounded-md border border-border p-2">
					<summary class="cursor-pointer text-caption text-muted-foreground">
						{t('page.executions.runtimeOverrides')}
					</summary>
					<div class="mt-2 grid grid-cols-2 gap-2">
						<Input
							bind:value={maxSteps}
							label={t('page.executions.maxSteps')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Input
							bind:value={timeoutMs}
							label={t('page.executions.timeoutMs')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Input
							bind:value={maxExecutionTimeMs}
							label={t('page.executions.maxExecutionTimeMs')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Select
							bind:value={enableCheckpoints}
							options={[
								{ value: '', label: t('page.executions.checkpointsDefault') },
								{ value: 'true', label: t('page.executions.checkpointsOn') },
								{ value: 'false', label: t('page.executions.checkpointsOff') },
							]}
							label={t('page.executions.checkpoints')}
							onchange={() => undefined}
						/>
						<Input
							bind:value={nodeTimeoutMs}
							label={t('page.executions.nodeTimeoutMs')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Input
							bind:value={maxPauseDurationMs}
							label={t('page.executions.maxPauseDurationMs')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Input
							bind:value={maxNavigationMultiplier}
							label={t('page.executions.navigationMultiplier')}
							placeholder={t('common.emptyUsesDefault')}
						/>
						<Input
							bind:value={loopMaxIterationsCap}
							label={t('page.executions.loopIterationsCap')}
							placeholder={t('common.emptyUsesDefault')}
						/>
					</div>
					{#if runtimeError}
						<p class="mt-1 text-micro text-destructive">{runtimeError}</p>
					{/if}
					<button
						type="button"
						class="mt-2 text-micro text-muted-foreground underline"
						onclick={() => resetRuntime()}
					>
						Reset to defaults
					</button>
				</details>
				<label class="flex cursor-pointer items-start gap-2 text-caption">
					<input type="checkbox" bind:checked={debugRun} class="mt-1 h-3.5 w-3.5 accent-current" />
					<span>
						Debug run of a subworkflow
						<span class="block text-micro text-muted-foreground">
							Subworkflows normally run via their parent; direct runs are for debugging only.
						</span>
					</span>
				</label>
				{#if debugRun}
					<p
						class="rounded-md border border-warning/40 bg-warning/10 px-2 py-1.5 text-caption text-muted-foreground"
					>
						This direct run is a debug run. Prefer triggering the parent workflow so lineage stays
						intact.
					</p>
				{/if}
			{:else}
				<Textarea
					bind:value={message}
					label={t('page.executions.taskMessage')}
					placeholder={t('page.executions.taskMessagePlaceholder')}
				/>
				<Select
					bind:value={model}
					options={modelOptions}
					label={t('page.executions.taskModel')}
					placeholder={t('page.executions.taskModelPlaceholder')}
				/>
				<Textarea
					bind:value={fileScope}
					label={t('page.executions.fileScopeJsonOptional')}
					placeholder={t('common.optionalJsonFileScope')}
				/>
				{#if fileScopeError}
					<p class="text-micro text-destructive">{fileScopeError}</p>
				{/if}
				<Textarea
					bind:value={conversationSeed}
					label={t('page.executions.conversationSeedJson')}
					placeholder={t('common.optionalPriorTurns')}
				/>
				{#if conversationSeedError}
					<p class="text-micro text-destructive">{conversationSeedError}</p>
				{/if}
				<div class="grid grid-cols-2 gap-2">
					<Input
						bind:value={maxIterations}
						label={t('page.executions.maxIterationsOptional')}
						placeholder={t('common.emptyUsesTemplateDefault')}
					/>
					<Input
						bind:value={tokenLimit}
						label={t('page.executions.tokenLimitOptional')}
						placeholder={t('common.emptyUsesTemplateDefault')}
					/>
				</div>
			{/if}
			<Button size="sm" disabled={starting} onclick={() => void start()}>
				<Icon name="play" size={13} />
				{starting ? t('page.executions.taskStarting') : t('page.executions.taskStart')}
			</Button>
		</div>
	{/if}
</Card>
