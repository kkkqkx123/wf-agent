/**
 * Trigger action and producer vocabulary, mirroring the backend
 * `TriggerAction` and `TriggerProducer` shapes. The action list is the
 * closed set the definition editor offers; execution-context support
 * decides which actions the editor may pair with message-node use.
 */
import type { TriggerActionType } from '#lib/types/models';

export type { TriggerActionType } from '#lib/types/models';

/** Every action variant, in backend declaration order. */
export const TRIGGER_ACTION_TYPES = [
	'stop_workflow_execution',
	'pause_workflow_execution',
	'resume_workflow_execution',
	'skip_node',
	'set_variable',
	'send_notification',
	'execute_triggered_subworkflow',
	'execute_script',
	'execute_triggered_agent_execution',
	'set_message_context',
	'append_message_context',
	'filter_message_context',
	'execute_workflow',
	'execute_agent',
	'execute_context_compression',
] as const;

/** Actions that cold-start a fresh run without an emitting execution. */
export const COLD_START_ACTION_TYPES: readonly string[] = ['execute_workflow', 'execute_agent'];

/**
 * Actions message nodes reject because they need the triggering event:
 * the parent conversation anchor, the routed compression snapshot, or
 * the absence of an emitting execution for cold starts.
 */
export const MESSAGE_NODE_REJECTED_ACTION_TYPES: readonly string[] = [
	'execute_triggered_agent_execution',
	'execute_context_compression',
	...COLD_START_ACTION_TYPES,
];

export function isTriggerActionType(value: string): value is TriggerActionType {
	return (TRIGGER_ACTION_TYPES as readonly string[]).includes(value);
}

export function isColdStartAction(actionType: string): boolean {
	return COLD_START_ACTION_TYPES.includes(actionType);
}

export function isMessageNodeRejectedAction(actionType: string): boolean {
	return MESSAGE_NODE_REJECTED_ACTION_TYPES.includes(actionType);
}

/** Producer kinds: event subscription (no producer) or an external feeder. */
export const TRIGGER_PRODUCER_KINDS = ['event', 'schedule', 'webhook'] as const;
export type TriggerProducerKind = (typeof TRIGGER_PRODUCER_KINDS)[number];

/**
 * Which target identifier fields an action carries, so the editor shows
 * exactly the ids the backend shape reads for the selected action.
 */
export function actionTargetField(actionType: string): 'workflow' | 'agent' | 'script' | null {
	switch (actionType) {
		case 'execute_workflow':
			return 'workflow';
		case 'execute_triggered_subworkflow':
			return 'workflow';
		case 'execute_agent':
		case 'execute_triggered_agent_execution':
			return 'agent';
		case 'execute_script':
			return 'script';
		default:
			return null;
	}
}
