import { client } from '#lib/api/client';
import { call, extractPage, requireData } from '#lib/api/envelope';
import type { PageResult } from '#lib/api/envelope';
import type { TriggerRecord } from '#lib/types/models';

/**
 * Trigger firing records are execution-scoped: a fire only has meaning
 * attached to the execution that emitted it or the execution it created.
 * There is deliberately no global listing, aggregate or manual cleanup
 * surface here — definitions live in the templates domain, retention in
 * settings, and cross-execution audit in the events stream.
 */
interface TriggerRecordDto {
	id?: string;
	trigger_name?: string;
	template_id?: string | null;
	template_version?: string | null;
	producer_source?: string | null;
	fire_id?: string | null;
	event?: string;
	execution_id?: string | null;
	agent_loop_id?: string | null;
	child_execution_id?: string | null;
	workflow_id?: string | null;
	outcome?: string;
	action_type?: string | null;
	execution_time_ms?: number | null;
	error?: string | null;
	result?: unknown;
	triggered_at?: number | string | null;
}

function toIso(value: number | string | null | undefined): string {
	if (value === null || value === undefined) return '';
	if (typeof value === 'string') return value;
	return new Date(value).toISOString();
}

/** The ledger stores the action result as JSON; render it as text. */
function toResultText(value: unknown): string {
	if (value === null || value === undefined) return '';
	return typeof value === 'string' ? value : JSON.stringify(value, null, 2);
}

function toTriggerRecord(d: TriggerRecordDto): TriggerRecord {
	return {
		id: d.id ?? '',
		triggerName: d.trigger_name ?? '',
		templateId: d.template_id ?? '',
		templateVersion: d.template_version ?? '',
		producerSource: d.producer_source ?? '',
		fireId: d.fire_id ?? '',
		event: d.event ?? '',
		executionId: d.execution_id ?? '',
		agentLoopId: d.agent_loop_id ?? '',
		childExecutionId: d.child_execution_id ?? '',
		workflowId: d.workflow_id ?? '',
		outcome: d.outcome ?? '',
		actionType: d.action_type ?? '',
		executionTimeMs: typeof d.execution_time_ms === 'number' ? d.execution_time_ms : 0,
		error: d.error ?? '',
		result: toResultText(d.result),
		triggeredAt: toIso(d.triggered_at),
	};
}

/**
 * Fires attached to one execution, in both directions: rows it emitted
 * and rows whose action created it. This is how a run's trigger origin
 * is read; the same name in another execution is another template pin.
 */
export async function listExecutionTriggers(
	executionId: string,
	params?: { limit?: number; offset?: number },
): Promise<PageResult<TriggerRecord>> {
	if (executionId === '') {
		throw new Error('Execution id must not be empty');
	}
	const data = await call<unknown>(
		client.GET('/api/v1/trigger-executions/by-execution/{executionId}', {
			params: {
				path: { executionId },
				query: { limit: params?.limit, offset: params?.offset },
			},
		}),
	);
	requireData(data, `Trigger records missing for execution ${executionId}`);
	const page = extractPage<TriggerRecordDto>(data);
	return { ...page, items: page.items.map(toTriggerRecord) };
}
