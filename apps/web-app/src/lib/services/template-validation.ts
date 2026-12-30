import { client } from '#lib/api/client';
import { ApiHttpError, call } from '#lib/api/envelope';
import { errorMessage } from '#lib/utils/error';
import { issueTargetsNode } from '#lib/graph/execution-projection';
import type { DisplayNode } from '#lib/graph/display-model';
import type { TemplateKind } from '#lib/types/models';
import { definitionHooks } from '#lib/services/hook-definition';
import { hookAllowsTrigger, hookFamilyOf, isKnownHookPoint } from '#lib/services/hook-vocabulary';
import { isColdStartAction, isReservedTriggerAction } from '#lib/services/trigger-vocabulary';

/**
 * Unified validation issue shared by the template drawer, the workflow
 * editor and the tool dialog. Local issues come from client field checks,
 * server issues from rule endpoints; both render in one list and locate
 * through the same field and node targeting.
 */
export interface TemplateIssue {
	source: 'local' | 'server';
	field: string | null;
	message: string;
	nodeId: string | null;
	/** True when the server check could not run (network, auth, server fault),
	 * as opposed to a real rule rejection. The UI must not read this as
	 * "definition is invalid". */
	unavailable?: boolean;
}

interface FieldCheck {
	field: string;
	message: string;
}

function asRecord(value: unknown): Record<string, unknown> {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: {};
}

function textOf(record: Record<string, unknown>, key: string): string {
	const value = record[key];
	return typeof value === 'string' ? value : '';
}

/** Empty or duplicate entries in a stored string-key list. */
function stringKeyChecks(value: unknown, field: string): FieldCheck[] {
	const checks: FieldCheck[] = [];
	if (!Array.isArray(value)) return checks;
	const seen = new Set<string>();
	let reportedEmpty = false;
	for (const item of value) {
		if (typeof item !== 'string') continue;
		if (item.trim() === '') {
			if (!reportedEmpty) {
				checks.push({ field, message: `${field}: keys must not be empty` });
				reportedEmpty = true;
			}
			continue;
		}
		if (seen.has(item)) {
			checks.push({ field, message: `${field}: duplicate key '${item}'` });
		}
		seen.add(item);
	}
	return checks;
}

/**
 * Structural check of a hook payload template value, mirroring the
 * backend syntax gate: unclosed or empty `{{ }}` expressions and a
 * stray close are rejected. Path grammar inside an expression stays
 * with the server gate.
 */
function payloadTemplateProblem(value: unknown): string | null {
	if (typeof value === 'string') {
		let rest = value;
		for (;;) {
			const start = rest.indexOf('{{');
			if (start === -1) break;
			const after = rest.slice(start + 2);
			const end = after.indexOf('}}');
			if (end === -1) return 'contains an unclosed template expression';
			if (after.slice(0, end).trim() === '') return 'contains an empty template expression';
			rest = after.slice(end + 2);
		}
		if (rest.includes('}}')) return 'contains a stray template close without open';
		return null;
	}
	if (Array.isArray(value)) {
		for (const item of value) {
			const problem = payloadTemplateProblem(item);
			if (problem) return problem;
		}
		return null;
	}
	if (value && typeof value === 'object') {
		for (const item of Object.values(value as Record<string, unknown>)) {
			const problem = payloadTemplateProblem(item);
			if (problem) return problem;
		}
	}
	return null;
}

/**
 * Local mirrors of the trigger rejections the server compile gate would
 * raise from stable vocabulary alone: producer target pairing, hook
 * point misuse and the NODE_CUSTOM_EVENT discriminator. Everything
 * needing registry state (competition scopes, cron grammar) stays with
 * the server gate.
 */
function triggerSemanticChecks(record: Record<string, unknown>): FieldCheck[] {
	const checks: FieldCheck[] = [];
	const action = asRecord(record.action_config);
	const actionType = textOf(action, 'action_type');
	if (isReservedTriggerAction(actionType)) {
		checks.push({
			field: 'action_config.action_type',
			message:
				'action_config.action_type: execute_context_compression is reserved for the builtin compression route',
		});
	}
	if (record.enabled === true && actionType.trim() === '') {
		checks.push({
			field: 'action_config',
			message: 'action_config: required for an enabled template',
		});
	}
	const producer = asRecord(record.producer);
	const hasProducer = typeof record.producer === 'object' && record.producer !== null;
	if (hasProducer) {
		const spec = asRecord(producer.spec);
		const target = asRecord(spec.target);
		const targetKind =
			typeof target.kind === 'string' && target.kind !== '' ? target.kind : 'create';
		const workflowId = textOf(target, 'workflow_id');
		const agentId = textOf(target, 'agent_id');
		if (producer.kind === 'schedule') {
			if (!textOf(spec, 'cron').trim()) {
				checks.push({ field: 'producer.spec.cron', message: 'producer.spec.cron: required' });
			}
			if (targetKind === 'execution_scoped') {
				checks.push({
					field: 'producer.spec.target',
					message:
						'producer.spec.target: execution-scoped schedules are rejected; use a create target',
				});
			}
		}
		if (targetKind === 'create') {
			const hasWorkflow = workflowId.trim() !== '';
			const hasAgent = agentId.trim() !== '';
			if (hasWorkflow === hasAgent) {
				checks.push({
					field: 'producer.spec.target',
					message:
						'producer.spec.target: a create target needs exactly one of workflow_id or agent_id',
				});
			}
		}
		if (producer.kind === 'webhook') {
			const auth = asRecord(spec.auth);
			if (auth.mode === 'token' && !textOf(auth, 'token').trim()) {
				checks.push({
					field: 'producer.spec.auth.token',
					message: 'producer.spec.auth.token: required for token auth',
				});
			}
			checks.push(...stringKeyChecks(spec.input_mapping, 'producer.spec.input_mapping'));
		}
		if (actionType !== '') {
			const coldStart = isColdStartAction(actionType);
			if (targetKind === 'create' && !coldStart) {
				checks.push({
					field: 'producer.spec.target',
					message:
						'producer.spec.target: a create target requires a cold-start action (execute_workflow or execute_agent)',
				});
			}
			if (targetKind === 'execution_scoped' && coldStart) {
				checks.push({
					field: 'producer.spec.target',
					message:
						'producer.spec.target: an execution-scoped target requires a contextual action; cold-start actions need a create target',
				});
			}
		}
		return checks;
	}
	const condition = asRecord(record.condition);
	const hasCondition = typeof record.condition === 'object' && record.condition !== null;
	if (!hasCondition) {
		checks.push({
			field: 'condition',
			message: 'condition: required (or a producer spec)',
		});
		return checks;
	}
	const eventType = textOf(condition, 'event_type');
	const expression = textOf(condition, 'condition');
	if (eventType.trim() === '' && expression.trim() !== '') {
		checks.push({
			field: 'condition.condition',
			message: 'condition.condition: an expression requires a concrete event_type',
		});
	}
	if (isKnownHookPoint(eventType)) {
		checks.push({
			field: 'condition.event_type',
			message:
				'condition.event_type: hook points are not event types; subscribe to HOOK_TRIGGERED with metadata.hook_type instead',
		});
	}
	if (eventType === 'NODE_CUSTOM_EVENT' && !textOf(condition, 'event_name').trim()) {
		checks.push({
			field: 'condition.event_name',
			message: 'condition.event_name: required when event_type is NODE_CUSTOM_EVENT',
		});
	}
	if ('execution_prefix' in condition && textOf(condition, 'execution_prefix').trim() === '') {
		checks.push({
			field: 'condition.execution_prefix',
			message: 'condition.execution_prefix: must not be empty when declared',
		});
	}
	checks.push(...stringKeyChecks(condition.metadata_exists, 'condition.metadata_exists'));
	if (eventType === 'HOOK_TRIGGERED') {
		const metadata = asRecord(condition.metadata);
		const hookRaw = metadata.hook_type;
		const hookTypes =
			typeof hookRaw === 'string'
				? [hookRaw]
				: Array.isArray(hookRaw)
					? hookRaw.filter((item): item is string => typeof item === 'string')
					: [];
		if ('hook_type' in metadata) {
			const shaped =
				typeof hookRaw === 'string'
					? hookRaw.trim() !== ''
					: Array.isArray(hookRaw) &&
						hookRaw.length > 0 &&
						hookRaw.every((item) => typeof item === 'string' && item.trim() !== '');
			if (!shaped) {
				checks.push({
					field: 'condition.metadata.hook_type',
					message: 'condition.metadata.hook_type: must be a hook name or a list of hook names',
				});
			}
		}
		if (hookTypes.some((hookType) => hookType !== '' && !hookAllowsTrigger(hookType))) {
			checks.push({
				field: 'condition.metadata.hook_type',
				message:
					'condition.metadata.hook_type: BEFORE_* points and the compression signal are closed to triggers',
			});
		}
	}
	return checks;
}

/** Local mirrors of the canonical hook rejections: known point names,
 * agent family membership, non-negative priority, a non-blank handler
 * name when one is set, and payload template structure. */
function hookSemanticChecks(kind: TemplateKind, record: Record<string, unknown>): FieldCheck[] {
	const checks: FieldCheck[] = [];
	for (const entry of definitionHooks(kind, record)) {
		if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
		const hook = entry as Record<string, unknown>;
		const hookType = textOf(hook, 'hook_type');
		if (!isKnownHookPoint(hookType)) {
			checks.push({
				field: 'hooks',
				message: `hooks: unknown hook_type '${hookType}'`,
			});
		} else if (kind === 'agent' && hookFamilyOf(hookType) !== 'agent') {
			checks.push({
				field: 'hooks',
				message: `hooks: hook_type '${hookType}' is not an agent hook point`,
			});
		}
		const payloadValue = 'event_payload' in hook ? hook.event_payload : hook.payload;
		const payloadProblem = payloadTemplateProblem(payloadValue);
		if (payloadProblem) {
			checks.push({ field: 'hooks', message: `hooks: payload ${payloadProblem}` });
		}
		if (typeof hook.priority === 'number' && hook.priority < 0) {
			checks.push({ field: 'hooks', message: 'hooks: priority must be >= 0' });
		}
		if ('handler' in hook && (!textOf(hook, 'handler') || textOf(hook, 'handler').trim() === '')) {
			checks.push({ field: 'hooks', message: 'hooks: handler must not be empty' });
		}
	}
	return checks;
}

function missingFieldChecks(kind: TemplateKind, record: Record<string, unknown>): FieldCheck[] {
	const checks: FieldCheck[] = [];
	if (typeof record.name !== 'string' || !record.name.trim()) {
		checks.push({ field: 'name', message: 'name: required' });
	}
	if (kind === 'trigger') {
		checks.push(...triggerSemanticChecks(record));
	}
	if (kind === 'workflow' || kind === 'agent') {
		checks.push(...hookSemanticChecks(kind, record));
	}
	if (kind === 'node' && (typeof record.node_type !== 'string' || !record.node_type.trim())) {
		checks.push({ field: 'node_type', message: 'node_type: required' });
	}
	return checks;
}

function asLocalIssues(checks: FieldCheck[]): TemplateIssue[] {
	return checks.map((check) => ({
		source: 'local' as const,
		field: check.field,
		message: check.message,
		nodeId: null,
	}));
}

/**
 * Synchronous local checks for live editor hints. Workflow and agent
 * kinds report hook entry problems here and everything else through
 * the server gate; trigger kinds additionally mirror the producer and
 * condition rejections that need only stable vocabulary.
 */
export function localTemplateIssues(kind: TemplateKind, definition: unknown): TemplateIssue[] {
	const record =
		definition && typeof definition === 'object' ? (definition as Record<string, unknown>) : null;
	if (!record) {
		return [
			{
				source: 'local',
				field: null,
				message: 'Definition must be a JSON object',
				nodeId: null,
			},
		];
	}
	return asLocalIssues(missingFieldChecks(kind, record));
}

/**
 * Map server rule issues to the unified model, resolving the first canvas
 * node whose id appears as a field-path segment. Unmatched issues stay
 * global with a null node id.
 */
export function serverTemplateIssues(
	issues: Array<{ field: string; message: string }>,
	nodes: DisplayNode[],
): TemplateIssue[] {
	return issues.map((issue) => ({
		source: 'server' as const,
		field: issue.field,
		message: issue.message,
		nodeId: nodes.find((node) => issueTargetsNode(issue.field, node.id))?.id ?? null,
	}));
}

/**
 * Server-side validation for an edited definition. Returns unified issues;
 * empty means the definition validates. Every kind validates through a
 * server dry-run endpoint before save; the server owns the final check on
 * save.
 *
 * Validation layers, shared by every definition kind:
 * - instant hint: synchronous `localTemplateIssues` while typing;
 * - compile gate: a server endpoint before save (`requiresServerCompileGate`);
 * - save: the server owns the final check, failures surface without rollback.
 */
/** Map a failed validation call: a 4xx rule rejection carries real issues; any
 * other failure means the check could not run, so it is flagged unavailable
 * rather than presented as a definition error. */
function toValidationIssue(e: unknown, fallback: string): TemplateIssue {
	if (e instanceof ApiHttpError && (e.status === 400 || e.status === 422)) {
		return { source: 'server', field: null, message: errorMessage(e, fallback), nodeId: null };
	}
	return {
		source: 'server',
		unavailable: true,
		field: null,
		message: errorMessage(e, 'Validation service unavailable'),
		nodeId: null,
	};
}

export async function validateTemplateDefinition(
	kind: TemplateKind,
	definition: unknown,
): Promise<TemplateIssue[]> {
	if (kind === 'workflow') {
		try {
			await call<unknown>(client.POST('/api/v1/workflows/validate', { body: definition }));
			return [];
		} catch (e) {
			return [toValidationIssue(e, 'Workflow invalid')];
		}
	}
	if (kind === 'agent') {
		try {
			await call<unknown>(client.POST('/api/v1/agents/validate', { body: definition }));
			return [];
		} catch (e) {
			return [toValidationIssue(e, 'Agent invalid')];
		}
	}
	if (kind === 'node') {
		try {
			await call<unknown>(
				client.POST('/api/v1/templates/node/validate', {
					body: definition,
				}),
			);
			return [];
		} catch (e) {
			return [toValidationIssue(e, 'Node template invalid')];
		}
	}
	try {
		await call<unknown>(
			client.POST('/api/v1/templates/trigger/validate', {
				body: definition,
			}),
		);
		return [];
	} catch (e) {
		return [toValidationIssue(e, 'Trigger template invalid')];
	}
}

/**
 * Unified definition editing model, shared by the template library and the
 * workflow detail page. A template is the reusable view of a definition; a
 * workflow is the runnable instance of the same definition shape. Every
 * kind goes through lock, draft, validate and promote against the same
 * endpoint shape; an unknown kind is an error and never guessed.
 */

/** Whether saving this kind must pass a server compile gate first. */
export function requiresServerCompileGate(kind: TemplateKind): boolean {
	void kind;
	return true;
}

/** Whether this kind has a single-writer editing lock on the backend. */
export function supportsDefinitionLock(kind: TemplateKind): boolean {
	void kind;
	return true;
}

/**
 * Where the server check for this kind happens: every kind validates
 * through a dry-run endpoint before save. Frontend field checks are
 * instant hints only.
 */
export function describeValidationGate(kind: TemplateKind): string {
	if (kind === 'workflow')
		return 'local hint + /workflows/validate + draft compile gate, final check on save';
	if (kind === 'agent') return 'local hint + /agents/validate compile gate, final check on save';
	if (kind === 'node')
		return 'local hint + /templates/node/validate compile gate, final check on save';
	return 'local hint + /templates/trigger/validate compile gate, final check on save';
}
