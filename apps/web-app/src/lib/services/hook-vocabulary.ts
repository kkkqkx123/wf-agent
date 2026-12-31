/**
 * Engine hook point vocabulary, mirroring the backend point descriptors
 * in `wf-types`: each known point carries its family, gate flag, effect
 * category and trigger openness in one table, and every exported roster
 * or predicate below is derived from that table. When the backend adds a
 * point, its descriptor row is the one place to mirror.
 *
 * This module holds names and classification only; hook execution itself
 * stays in the engine.
 */

export type HookFamily = 'agent' | 'workflow' | 'chat' | 'internal';

/**
 * Effect category of a point: request points decide whether the guarded
 * step runs and need a sync handler, mutated points can change in-step
 * state, observable points are loss-tolerant without one.
 */
export type HookEffect = 'observable' | 'request' | 'mutated';

/** Classification facts for one hook point. */
export interface HookPointDescriptor {
	name: string;
	family: HookFamily;
	/** A synchronous handler veto blocks the guarded step. */
	gate: boolean;
	effect: HookEffect;
	/** A trigger template may subscribe via the `HOOK_TRIGGERED` audit event. */
	triggerOpen: boolean;
}

/** Every known hook point, grouped by the chain that fires it. */
export const HOOK_POINT_DESCRIPTORS: readonly HookPointDescriptor[] = [
	// Agent loop chain.
	{ name: 'BEFORE_ITERATION', family: 'agent', gate: false, effect: 'observable', triggerOpen: false },
	{ name: 'AFTER_ITERATION', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'BEFORE_LLM_CALL', family: 'agent', gate: false, effect: 'observable', triggerOpen: false },
	{ name: 'AFTER_LLM_CALL', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'BEFORE_TOOL_CALL', family: 'agent', gate: true, effect: 'observable', triggerOpen: false },
	{ name: 'AFTER_TOOL_CALL', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'BEFORE_AGENT', family: 'agent', gate: false, effect: 'observable', triggerOpen: false },
	{ name: 'AFTER_AGENT', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'SUBAGENT_START', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'SUBAGENT_STOP', family: 'agent', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'BEFORE_USER_PROMPT', family: 'agent', gate: false, effect: 'observable', triggerOpen: false },
	// Workflow chain.
	{ name: 'BEFORE_EXECUTE', family: 'workflow', gate: true, effect: 'observable', triggerOpen: false },
	{ name: 'AFTER_EXECUTE', family: 'workflow', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'ON_ERROR', family: 'workflow', gate: false, effect: 'mutated', triggerOpen: true },
	{ name: 'WORKFLOW_BEFORE', family: 'workflow', gate: false, effect: 'mutated', triggerOpen: true },
	{ name: 'WORKFLOW_AFTER', family: 'workflow', gate: false, effect: 'mutated', triggerOpen: true },
	// Chat session chain.
	{ name: 'BEFORE_CHAT_TURN', family: 'chat', gate: true, effect: 'request', triggerOpen: false },
	{ name: 'AFTER_CHAT_TURN', family: 'chat', gate: false, effect: 'observable', triggerOpen: true },
	{ name: 'BEFORE_TITLE_GENERATION', family: 'chat', gate: true, effect: 'request', triggerOpen: false },
	{ name: 'BEFORE_RECAP_GENERATION', family: 'chat', gate: true, effect: 'request', triggerOpen: false },
	// Internal engine signal: audit copy only, never a user trigger source.
	{ name: 'CONTEXT_COMPRESSION_REQUESTED', family: 'internal', gate: true, effect: 'request', triggerOpen: false },
];

function namesOfFamily(family: HookFamily): readonly string[] {
	return HOOK_POINT_DESCRIPTORS.filter((d) => d.family === family).map((d) => d.name);
}

/** Points fired by the agent engine at iteration / LLM / tool-call boundaries. */
export const AGENT_HOOK_TYPES: readonly string[] = namesOfFamily('agent');

/** Points fired per workflow node plus around the whole execution. */
export const WORKFLOW_HOOK_TYPES: readonly string[] = namesOfFamily('workflow');

/** Points fired by the tool-free chat session chain; plugin handlers only. */
export const CHAT_HOOK_TYPES: readonly string[] = namesOfFamily('chat');

/** Internal engine signal: audit copy only, never a user trigger source. */
export const INTERNAL_SIGNAL_TYPES: readonly string[] = namesOfFamily('internal');

export const ALL_KNOWN_HOOK_TYPES: readonly string[] = HOOK_POINT_DESCRIPTORS.map((d) => d.name);

/** Points where a synchronous handler veto blocks the guarded step. */
export const GATE_HOOK_TYPES: readonly string[] = HOOK_POINT_DESCRIPTORS.filter(
	(d) => d.gate
).map((d) => d.name);

/** Descriptor for a hook point, or null for unknown names. */
export function hookPointDescriptor(hookType: string): HookPointDescriptor | null {
	return HOOK_POINT_DESCRIPTORS.find((d) => d.name === hookType) ?? null;
}

/** Which point family a hook type belongs to; null for unknown names. */
export function hookFamilyOf(hookType: string): HookFamily | null {
	return hookPointDescriptor(hookType)?.family ?? null;
}

/** Whether the name is a known hook point in any family. */
export function isKnownHookPoint(hookType: string): boolean {
	return hookPointDescriptor(hookType) !== null;
}

/** Whether a handler veto at this point can block execution. */
export function isGateHook(hookType: string): boolean {
	return hookPointDescriptor(hookType)?.gate ?? false;
}

/**
 * Effect category of a hook point. Unknown names default to observable,
 * matching the backend's forward-compatible default.
 */
export function hookEffectOf(hookType: string): HookEffect {
	return hookPointDescriptor(hookType)?.effect ?? 'observable';
}

/**
 * Whether a sync handler is required for the point to be fully wired.
 * A trigger rule matching the audit event only observes asynchronously
 * after the fire, so it never substitutes for synchronous handling.
 */
export function hookRequiresHandler(hookType: string): boolean {
	return hookEffectOf(hookType) !== 'observable';
}

/**
 * Whether a trigger template may subscribe to this point through the
 * `HOOK_TRIGGERED` audit event. Internal signals and pre-step points are
 * closed: trigger actions run asynchronously after the fire and can
 * never gate the guarded step. Unknown names stay open, matching the
 * backend default.
 */
export function hookAllowsTrigger(hookType: string): boolean {
	return hookPointDescriptor(hookType)?.triggerOpen ?? true;
}

/** Known points a trigger template may legally subscribe to. */
export const TRIGGER_OPEN_HOOK_TYPES: readonly string[] =
	HOOK_POINT_DESCRIPTORS.filter((d) => d.triggerOpen).map((d) => d.name);

/** Points offered by the definition editor for the given template kind. */
export function hookTypesForKind(kind: 'workflow' | 'agent'): readonly string[] {
	return kind === 'workflow' ? WORKFLOW_HOOK_TYPES : AGENT_HOOK_TYPES;
}
