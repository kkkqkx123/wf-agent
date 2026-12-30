import { actionTargetField, type TriggerProducerKind } from '#lib/services/trigger-vocabulary';

/**
 * Structured view of a stored trigger definition and its immutable
 * builders. The stored shape is the backend one: an optional producer
 * (`{kind, spec}`), an authored condition for plain event subscriptions
 * and an `action_config`. Unknown keys inside every section survive
 * edits untouched, so JSON-only fields (payload templates, script
 * parameters, timeouts) round-trip through the form tab unchanged.
 */

export type TriggerTargetKind = 'create' | 'execution_scoped';

export interface TriggerProducerView {
	kind: TriggerProducerKind;
	/** Schedule only. */
	cron: string;
	tz: string;
	misfire: string;
	enabled: boolean;
	/** Webhook only. */
	authMode: 'none' | 'token';
	authToken: string;
	inputMapping: string[];
	targetKind: TriggerTargetKind;
	workflowId: string;
	agentId: string;
}

export interface TriggerConditionView {
	eventType: string;
	eventName: string;
	expression: string;
	executionPrefix: string;
	/**
	 * Hook points subscribed through the HOOK_TRIGGERED audit event. The
	 * backend matches any listed point, so the stored value may be a plain
	 * string or a string array; the view always holds the full set.
	 */
	hookTypes: string[];
	metadataExists: string[];
}

export interface TriggerActionView {
	actionType: string;
	workflowId: string;
	agentId: string;
	scriptName: string;
}

export interface TriggerDefinitionView {
	producer: TriggerProducerView;
	condition: TriggerConditionView;
	action: TriggerActionView;
}

function asRecord(value: unknown): Record<string, unknown> {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: {};
}

function textField(record: Record<string, unknown>, key: string): string {
	const value = record[key];
	return typeof value === 'string' ? value : '';
}

function stringList(value: unknown): string[] {
	if (!Array.isArray(value)) return [];
	return value.filter((item): item is string => typeof item === 'string');
}

function setOrDelete(record: Record<string, unknown>, key: string, value: unknown): void {
	if (value === undefined || value === '' || (Array.isArray(value) && value.length === 0)) {
		delete record[key];
	} else {
		record[key] = value;
	}
}

const DEFAULT_PRODUCER: TriggerProducerView = {
	kind: 'event',
	cron: '',
	tz: '',
	misfire: 'skip',
	enabled: true,
	authMode: 'none',
	authToken: '',
	inputMapping: [],
	targetKind: 'create',
	workflowId: '',
	agentId: '',
};

/** Parse the three editable sections of a stored trigger definition. */
export function parseTriggerDefinition(definition: unknown): TriggerDefinitionView {
	const def = asRecord(definition);
	const producer = asRecord(def.producer);
	const spec = asRecord(producer.spec);
	const target = asRecord(spec.target);
	const auth = asRecord(spec.auth);
	const producerKind = producer.kind;
	const condition = asRecord(def.condition);
	const metadata = asRecord(condition.metadata);
	const hookRaw = metadata.hook_type;
	const action = asRecord(def.action_config);
	const targetKindValue = target.kind;
	return {
		producer: {
			...DEFAULT_PRODUCER,
			kind: producerKind === 'schedule' || producerKind === 'webhook' ? producerKind : 'event',
			cron: textField(spec, 'cron'),
			tz: textField(spec, 'tz'),
			misfire: textField(spec, 'misfire') || 'skip',
			enabled: spec.enabled !== false,
			authMode: auth.mode === 'token' ? 'token' : 'none',
			authToken: textField(auth, 'token'),
			inputMapping: stringList(spec.input_mapping),
			targetKind: targetKindValue === 'execution_scoped' ? 'execution_scoped' : 'create',
			workflowId: textField(target, 'workflow_id'),
			agentId: textField(target, 'agent_id'),
		},
		condition: {
			eventType: textField(condition, 'event_type'),
			eventName: textField(condition, 'event_name'),
			expression: textField(condition, 'condition'),
			executionPrefix: textField(condition, 'execution_prefix'),
			hookTypes:
				typeof hookRaw === 'string'
					? hookRaw === ''
						? []
						: [hookRaw]
					: stringList(hookRaw).filter((item) => item !== ''),
			metadataExists: stringList(condition.metadata_exists),
		},
		action: {
			actionType: textField(action, 'action_type'),
			workflowId: textField(action, 'workflow_id') || textField(action, 'triggered_workflow_id'),
			agentId: textField(action, 'agent_id'),
			scriptName: textField(action, 'script_name'),
		},
	};
}

function targetRecord(view: TriggerProducerView, existing?: unknown): Record<string, unknown> {
	// Merge over the stored target so fields the form does not edit (the
	// creation input payload) survive a producer edit untouched.
	const target: Record<string, unknown> = { ...asRecord(existing), kind: view.targetKind };
	setOrDelete(target, 'workflow_id', view.workflowId);
	setOrDelete(target, 'agent_id', view.agentId);
	return target;
}

/**
 * Write the producer section. Choosing a producer drops the authored
 * condition: the backend derives it from the producer spec and the
 * template name at save time, so a stored copy would only drift.
 * Schedule targets are always creation targets because an
 * execution-scoped schedule has no binding surface and is rejected.
 */
export function withTriggerProducer(
	definition: unknown,
	view: TriggerProducerView,
): Record<string, unknown> {
	const def = { ...asRecord(definition) };
	if (view.kind === 'event') {
		delete def.producer;
		return def;
	}
	const existing = asRecord(asRecord(def.producer).spec);
	const spec: Record<string, unknown> = { ...existing };
	if (view.kind === 'schedule') {
		setOrDelete(spec, 'cron', view.cron);
		setOrDelete(spec, 'tz', view.tz);
		setOrDelete(spec, 'misfire', view.misfire === 'skip' ? undefined : view.misfire);
		spec.enabled = view.enabled;
		spec.target = targetRecord({ ...view, targetKind: 'create' }, existing.target);
		delete spec.auth;
		delete spec.input_mapping;
	} else {
		const auth: Record<string, unknown> = { mode: view.authMode };
		if (view.authMode === 'token') setOrDelete(auth, 'token', view.authToken);
		spec.auth = auth;
		setOrDelete(spec, 'input_mapping', view.inputMapping);
		spec.target = targetRecord(view, existing.target);
		delete spec.cron;
		delete spec.tz;
		delete spec.misfire;
		delete spec.enabled;
	}
	def.producer = { kind: view.kind, spec };
	delete def.condition;
	return def;
}

/** The condition a producer derives; shown read-only in the form. */
export function derivedProducerCondition(definition: unknown): {
	eventType: string;
	eventName: string;
} {
	const def = asRecord(definition);
	return { eventType: 'NODE_CUSTOM_EVENT', eventName: textField(def, 'name') };
}

/**
 * Write the authored condition. No-op while a producer is present,
 * because the producer-derived condition replaces the authored one.
 */
export function withTriggerCondition(
	definition: unknown,
	view: TriggerConditionView,
): Record<string, unknown> {
	const def = { ...asRecord(definition) };
	if (def.producer && typeof def.producer === 'object') return def;
	const condition: Record<string, unknown> = { ...asRecord(def.condition) };
	setOrDelete(condition, 'event_type', view.eventType);
	setOrDelete(condition, 'event_name', view.eventName);
	setOrDelete(condition, 'condition', view.expression);
	setOrDelete(condition, 'execution_prefix', view.executionPrefix);
	setOrDelete(condition, 'metadata_exists', view.metadataExists);
	const metadata: Record<string, unknown> = { ...asRecord(condition.metadata) };
	setOrDelete(
		metadata,
		'hook_type',
		view.hookTypes.length === 0
			? undefined
			: view.hookTypes.length === 1
				? view.hookTypes[0]
				: [...view.hookTypes],
	);
	setOrDelete(condition, 'metadata', Object.keys(metadata).length === 0 ? undefined : metadata);
	if (Object.keys(condition).length === 0) {
		delete def.condition;
	} else {
		def.condition = condition;
	}
	return def;
}

/**
 * Write the action section's type and target identifier. The workflow
 * identifier key depends on the action kind (cold-start workflow versus
 * triggered subworkflow), so both candidate keys are cleared first.
 */
export function withTriggerAction(
	definition: unknown,
	view: TriggerActionView,
): Record<string, unknown> {
	const def = { ...asRecord(definition) };
	const action: Record<string, unknown> = { ...asRecord(def.action_config) };
	setOrDelete(action, 'action_type', view.actionType);
	delete action.workflow_id;
	delete action.triggered_workflow_id;
	delete action.agent_id;
	delete action.script_name;
	if (view.actionType !== '') {
		const field = actionTargetField(view.actionType);
		if (field === 'workflow') {
			const key =
				view.actionType === 'execute_triggered_subworkflow'
					? 'triggered_workflow_id'
					: 'workflow_id';
			setOrDelete(action, key, view.workflowId);
		} else if (field === 'agent') {
			setOrDelete(action, 'agent_id', view.agentId);
		} else if (field === 'script') {
			setOrDelete(action, 'script_name', view.scriptName);
		}
	}
	if (Object.keys(action).length === 0) {
		delete def.action_config;
	} else {
		def.action_config = action;
	}
	return def;
}
