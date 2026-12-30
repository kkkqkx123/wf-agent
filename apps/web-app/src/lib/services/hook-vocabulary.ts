/**
 * Engine hook point vocabulary, mirroring the backend constants in
 * `wf-types`: the agent, workflow and chat point families plus the
 * internal compression signal. The point lists decide which names the
 * definition editors may offer; hook execution itself stays in the
 * engine, so this module holds names and predicates only.
 */

/** Points fired by the agent engine at iteration / LLM / tool-call boundaries. */
export const AGENT_HOOK_TYPES = [
	'BEFORE_ITERATION',
	'AFTER_ITERATION',
	'BEFORE_LLM_CALL',
	'AFTER_LLM_CALL',
	'BEFORE_TOOL_CALL',
	'AFTER_TOOL_CALL',
	'BEFORE_AGENT',
	'AFTER_AGENT',
	'SUBAGENT_START',
	'SUBAGENT_STOP',
	'BEFORE_USER_PROMPT',
] as const;

/** Points fired per workflow node plus around the whole execution. */
export const WORKFLOW_HOOK_TYPES = [
	'BEFORE_EXECUTE',
	'AFTER_EXECUTE',
	'ON_ERROR',
	'WORKFLOW_BEFORE',
	'WORKFLOW_AFTER',
] as const;

/** Points fired by the tool-free chat session chain; plugin handlers only. */
export const CHAT_HOOK_TYPES = [
	'BEFORE_CHAT_TURN',
	'AFTER_CHAT_TURN',
	'BEFORE_TITLE_GENERATION',
	'BEFORE_RECAP_GENERATION',
] as const;

/** Internal engine signal: audit copy only, never a user trigger source. */
export const INTERNAL_SIGNAL_TYPES = ['CONTEXT_COMPRESSION_REQUESTED'] as const;

export const ALL_KNOWN_HOOK_TYPES: readonly string[] = [
	...AGENT_HOOK_TYPES,
	...WORKFLOW_HOOK_TYPES,
	...CHAT_HOOK_TYPES,
	...INTERNAL_SIGNAL_TYPES,
];

/** Points where a synchronous handler veto blocks the guarded step. */
export const GATE_HOOK_TYPES: readonly string[] = [
	'BEFORE_EXECUTE',
	'BEFORE_TOOL_CALL',
	'BEFORE_CHAT_TURN',
	'BEFORE_TITLE_GENERATION',
	'BEFORE_RECAP_GENERATION',
	'CONTEXT_COMPRESSION_REQUESTED',
];

export type HookFamily = 'agent' | 'workflow' | 'chat' | 'internal';

const FAMILIES: ReadonlyArray<readonly [HookFamily, readonly string[]]> = [
	['agent', AGENT_HOOK_TYPES],
	['workflow', WORKFLOW_HOOK_TYPES],
	['chat', CHAT_HOOK_TYPES],
	['internal', INTERNAL_SIGNAL_TYPES],
];

/** Which point family a hook type belongs to; null for unknown names. */
export function hookFamilyOf(hookType: string): HookFamily | null {
	for (const [family, points] of FAMILIES) {
		if (points.includes(hookType)) return family;
	}
	return null;
}

/** Whether the name is a known hook point in any family. */
export function isKnownHookPoint(hookType: string): boolean {
	return hookFamilyOf(hookType) !== null;
}

/** Whether a handler veto at this point can block execution. */
export function isGateHook(hookType: string): boolean {
	return GATE_HOOK_TYPES.includes(hookType);
}

/**
 * Effect category of a hook point, mirroring the backend classification:
 * request points decide whether the guarded step runs and need a sync
 * handler, mutated points can change in-step state, observable points
 * are loss-tolerant without one. Unknown names default to observable.
 */
export type HookEffect = 'observable' | 'request' | 'mutated';

export function hookEffectOf(hookType: string): HookEffect {
	if (INTERNAL_SIGNAL_TYPES.includes(hookType as (typeof INTERNAL_SIGNAL_TYPES)[number])) {
		return 'request';
	}
	if (
		hookType === 'BEFORE_CHAT_TURN' ||
		hookType === 'BEFORE_TITLE_GENERATION' ||
		hookType === 'BEFORE_RECAP_GENERATION'
	) {
		return 'request';
	}
	if (hookType === 'ON_ERROR' || hookType === 'WORKFLOW_BEFORE' || hookType === 'WORKFLOW_AFTER') {
		return 'mutated';
	}
	return 'observable';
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
 * `HOOK_TRIGGERED` audit event. Internal signals and every `BEFORE_*`
 * point are closed: trigger actions run asynchronously after the fire
 * and can never gate the guarded step.
 */
export function hookAllowsTrigger(hookType: string): boolean {
	if (INTERNAL_SIGNAL_TYPES.includes(hookType as (typeof INTERNAL_SIGNAL_TYPES)[number])) {
		return false;
	}
	return !hookType.startsWith('BEFORE_');
}

/** Known points a trigger template may legally subscribe to. */
export const TRIGGER_OPEN_HOOK_TYPES: readonly string[] =
	ALL_KNOWN_HOOK_TYPES.filter(hookAllowsTrigger);

/** Points offered by the definition editor for the given template kind. */
export function hookTypesForKind(kind: 'workflow' | 'agent'): readonly string[] {
	return kind === 'workflow' ? WORKFLOW_HOOK_TYPES : AGENT_HOOK_TYPES;
}
