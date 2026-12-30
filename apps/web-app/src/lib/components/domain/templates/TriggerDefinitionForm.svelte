<script lang="ts">
	import Input from '#lib/ui/components/Input.svelte';
	import Select from '#lib/ui/components/Select.svelte';
	import Textarea from '#lib/ui/components/Textarea.svelte';
	import Checkbox from '#lib/ui/components/Checkbox.svelte';
	import {
		derivedProducerCondition,
		parseTriggerDefinition,
		withTriggerAction,
		withTriggerCondition,
		withTriggerProducer,
		type TriggerActionView,
		type TriggerConditionView,
		type TriggerProducerView,
	} from '#lib/services/trigger-definition';
	import { TRIGGER_OPEN_HOOK_TYPES } from '#lib/services/hook-vocabulary';
	import { actionTargetField, USER_TRIGGER_ACTION_TYPES } from '#lib/services/trigger-vocabulary';
	import { t } from '#lib/i18n';

	interface Props {
		definition: Record<string, unknown>;
		onchange: (next: Record<string, unknown>) => void;
	}

	let { definition, onchange }: Props = $props();

	const view = $derived(parseTriggerDefinition(definition));
	const producerCondition = $derived(derivedProducerCondition(definition));
	const targetField = $derived(actionTargetField(view.action.actionType));

	const producerOptions = [
		{ value: 'event', label: t('domain.triggerForm.producerEvent') },
		{ value: 'schedule', label: t('domain.triggerForm.producerSchedule') },
		{ value: 'webhook', label: t('domain.triggerForm.producerWebhook') },
	];
	const misfireOptions = ['skip', 'fire_once', 'fire_all'].map((value) => ({
		value,
		label: value,
	}));
	const authModeOptions = [
		{ value: 'none', label: t('domain.triggerForm.authNone') },
		{ value: 'token', label: t('domain.triggerForm.authToken') },
	];
	const targetKindOptions = [
		{ value: 'create', label: t('domain.triggerForm.targetCreate') },
		{ value: 'execution_scoped', label: t('domain.triggerForm.targetScoped') },
	];
	// Stored points outside the trigger-open set stay selectable so an
	// existing subscription is never silently dropped by an unrelated edit.
	const hookTypeOptions = $derived.by(() => [
		...TRIGGER_OPEN_HOOK_TYPES,
		...view.condition.hookTypes.filter((hookType) => !TRIGGER_OPEN_HOOK_TYPES.includes(hookType)),
	]);
	// The reserved builtin action stays visible when a stored definition
	// already carries it; it is simply never offered as a new choice.
	const actionOptions = $derived.by(() => {
		const options: Array<{ value: string; label: string }> = USER_TRIGGER_ACTION_TYPES.map(
			(actionType) => ({
				value: actionType,
				label: actionType,
			}),
		);
		const current = view.action.actionType;
		if (current !== '' && !(USER_TRIGGER_ACTION_TYPES as readonly string[]).includes(current)) {
			options.push({ value: current, label: current });
		}
		return options;
	});

	function commitProducer(patch: Partial<TriggerProducerView>): void {
		onchange(withTriggerProducer(definition, { ...view.producer, ...patch }));
	}

	function commitCondition(patch: Partial<TriggerConditionView>): void {
		const next = { ...view.condition, ...patch };
		if (next.eventType !== 'HOOK_TRIGGERED') next.hookTypes = [];
		onchange(withTriggerCondition(definition, next));
	}

	function toggleHookType(hookType: string, selected: boolean): void {
		const current = view.condition.hookTypes;
		const hookTypes = selected
			? current.includes(hookType)
				? current
				: [...current, hookType]
			: current.filter((item) => item !== hookType);
		commitCondition({ hookTypes });
	}

	function commitAction(patch: Partial<TriggerActionView>): void {
		onchange(withTriggerAction(definition, { ...view.action, ...patch }));
	}

	function inputValue(event: Event): string {
		return (event.currentTarget as HTMLInputElement | HTMLTextAreaElement).value;
	}

	function commaList(text: string): string[] {
		return text
			.split(',')
			.map((item) => item.trim())
			.filter(Boolean);
	}
</script>

<div class="mt-4 space-y-4 border-t border-border pt-3">
	<div>
		<p class="mb-2 text-caption font-medium text-foreground">
			{t('domain.triggerForm.producerTitle')}
		</p>
		<Select
			size="sm"
			label={t('domain.triggerForm.producerKind')}
			value={view.producer.kind}
			options={producerOptions}
			onchange={(kind) => commitProducer({ kind: kind as TriggerProducerView['kind'] })}
		/>
		{#if view.producer.kind === 'schedule'}
			<div class="mt-2 space-y-2">
				<Input
					size="sm"
					label={t('domain.triggerForm.cron')}
					value={view.producer.cron}
					placeholder="0 2 * * *"
					oninput={(event) => commitProducer({ cron: inputValue(event) })}
				/>
				<Input
					size="sm"
					label={t('domain.triggerForm.timezone')}
					value={view.producer.tz}
					placeholder="UTC"
					oninput={(event) => commitProducer({ tz: inputValue(event) })}
				/>
				<Select
					size="sm"
					label={t('domain.triggerForm.misfire')}
					value={view.producer.misfire}
					options={misfireOptions}
					onchange={(misfire) => commitProducer({ misfire })}
				/>
				<Checkbox
					label={t('domain.triggerForm.enabled')}
					checked={view.producer.enabled}
					onchange={(enabled) => commitProducer({ enabled })}
				/>
				<p class="text-micro text-muted-foreground">{t('domain.triggerForm.scheduleCreateNote')}</p>
				<Input
					size="sm"
					label={t('domain.triggerForm.workflowId')}
					value={view.producer.workflowId}
					oninput={(event) => commitProducer({ workflowId: inputValue(event) })}
				/>
				<Input
					size="sm"
					label={t('domain.triggerForm.agentId')}
					value={view.producer.agentId}
					oninput={(event) => commitProducer({ agentId: inputValue(event) })}
				/>
			</div>
		{:else if view.producer.kind === 'webhook'}
			<div class="mt-2 space-y-2">
				<Select
					size="sm"
					label={t('domain.triggerForm.authMode')}
					value={view.producer.authMode}
					options={authModeOptions}
					onchange={(authMode) =>
						commitProducer({ authMode: authMode as TriggerProducerView['authMode'] })}
				/>
				{#if view.producer.authMode === 'token'}
					<Input
						size="sm"
						label={t('domain.triggerForm.authToken')}
						value={view.producer.authToken}
						oninput={(event) => commitProducer({ authToken: inputValue(event) })}
					/>
				{/if}
				<Select
					size="sm"
					label={t('domain.triggerForm.targetKind')}
					value={view.producer.targetKind}
					options={targetKindOptions}
					onchange={(targetKind) =>
						commitProducer({ targetKind: targetKind as TriggerProducerView['targetKind'] })}
				/>
				{#if view.producer.targetKind === 'create'}
					<Input
						size="sm"
						label={t('domain.triggerForm.workflowId')}
						value={view.producer.workflowId}
						oninput={(event) => commitProducer({ workflowId: inputValue(event) })}
					/>
					<Input
						size="sm"
						label={t('domain.triggerForm.agentId')}
						value={view.producer.agentId}
						oninput={(event) => commitProducer({ agentId: inputValue(event) })}
					/>
				{:else}
					<p class="text-micro text-muted-foreground">{t('domain.triggerForm.scopedNote')}</p>
				{/if}
				<Input
					size="sm"
					label={t('domain.triggerForm.inputMapping')}
					value={view.producer.inputMapping.join(', ')}
					oninput={(event) => commitProducer({ inputMapping: commaList(inputValue(event)) })}
				/>
			</div>
		{/if}
	</div>

	<div>
		<p class="mb-2 text-caption font-medium text-foreground">
			{t('domain.triggerForm.conditionTitle')}
		</p>
		{#if view.producer.kind !== 'event'}
			<p class="text-micro text-muted-foreground">
				{t('domain.triggerForm.derivedCondition')}
				<span class="font-mono">{producerCondition.eventType} / {producerCondition.eventName}</span>
			</p>
		{:else}
			<div class="space-y-2">
				<Input
					size="sm"
					label={t('domain.triggerForm.eventType')}
					value={view.condition.eventType}
					placeholder="NODE_CUSTOM_EVENT"
					oninput={(event) => commitCondition({ eventType: inputValue(event) })}
				/>
				<Input
					size="sm"
					label={t('domain.triggerForm.eventName')}
					value={view.condition.eventName}
					oninput={(event) => commitCondition({ eventName: inputValue(event) })}
				/>
				{#if view.condition.eventType === 'HOOK_TRIGGERED'}
					<div class="space-y-1">
						<span class="text-caption text-muted-foreground">
							{t('domain.triggerForm.hookType')}
						</span>
						<div class="grid grid-cols-2 gap-x-3 gap-y-1.5">
							{#each hookTypeOptions as hookType (hookType)}
								<Checkbox
									label={hookType}
									checked={view.condition.hookTypes.includes(hookType)}
									onchange={(checked) => toggleHookType(hookType, checked)}
								/>
							{/each}
						</div>
						<p class="text-micro text-muted-foreground">{t('domain.triggerForm.hookTypeNote')}</p>
					</div>
				{/if}
				<Input
					size="sm"
					label={t('domain.triggerForm.executionPrefix')}
					value={view.condition.executionPrefix}
					oninput={(event) => commitCondition({ executionPrefix: inputValue(event) })}
				/>
				<Textarea
					label={t('domain.triggerForm.expression')}
					value={view.condition.expression}
					oninput={(event) => commitCondition({ expression: inputValue(event) })}
				/>
				<Input
					size="sm"
					label={t('domain.triggerForm.metadataExists')}
					value={view.condition.metadataExists.join(', ')}
					oninput={(event) => commitCondition({ metadataExists: commaList(inputValue(event)) })}
				/>
			</div>
		{/if}
	</div>

	<div>
		<p class="mb-2 text-caption font-medium text-foreground">
			{t('domain.triggerForm.actionTitle')}
		</p>
		<div class="space-y-2">
			<Select
				size="sm"
				label={t('domain.triggerForm.actionType')}
				value={view.action.actionType}
				options={actionOptions}
				placeholder={t('domain.triggerForm.actionTypePlaceholder')}
				onchange={(actionType) => commitAction({ actionType })}
			/>
			{#if targetField === 'workflow'}
				<Input
					size="sm"
					label={t('domain.triggerForm.workflowId')}
					value={view.action.workflowId}
					oninput={(event) => commitAction({ workflowId: inputValue(event) })}
				/>
			{:else if targetField === 'agent'}
				<Input
					size="sm"
					label={t('domain.triggerForm.agentId')}
					value={view.action.agentId}
					oninput={(event) => commitAction({ agentId: inputValue(event) })}
				/>
			{:else if targetField === 'script'}
				<Input
					size="sm"
					label={t('domain.triggerForm.scriptName')}
					value={view.action.scriptName}
					oninput={(event) => commitAction({ scriptName: inputValue(event) })}
				/>
			{/if}
			<p class="text-micro text-muted-foreground">{t('domain.triggerForm.actionJsonNote')}</p>
		</div>
	</div>
</div>
