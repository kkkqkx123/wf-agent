import { client } from '#lib/api/client';
import { call, extractPage, requireData } from '#lib/api/envelope';
import type { PageResult } from '#lib/api/envelope';
import type { TriggerRecord } from '#lib/types/models';

interface TriggerRecordDto {
	id?: string;
	trigger_name?: string;
	trigger_type?: string;
	event?: string;
	execution_id?: string | null;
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
		triggerType: d.trigger_type ?? '',
		event: d.event ?? '',
		executionId: d.execution_id ?? '',
		workflowId: d.workflow_id ?? '',
		outcome: d.outcome ?? '',
		actionType: d.action_type ?? '',
		executionTimeMs: typeof d.execution_time_ms === 'number' ? d.execution_time_ms : 0,
		error: d.error ?? '',
		result: toResultText(d.result),
		triggeredAt: toIso(d.triggered_at),
	};
}

export async function listTriggerExecutions(params?: {
	limit?: number;
	offset?: number;
	triggerName?: string;
	executionId?: string;
	workflowId?: string;
	outcome?: string;
}): Promise<PageResult<TriggerRecord>> {
	const data = await call<unknown>(
		client.GET('/api/v1/trigger-executions', {
			params: {
				query: {
					limit: params?.limit,
					offset: params?.offset,
					trigger_name: params?.triggerName,
					execution_id: params?.executionId,
					workflow_id: params?.workflowId,
					outcome: params?.outcome,
				},
			},
		}),
	);
	requireData(data, 'Trigger executions');
	const page = extractPage<TriggerRecordDto>(data);
	return { ...page, items: page.items.map(toTriggerRecord) };
}

/** Fires recorded for one execution. The listening ledger is execution
 * scoped, so this is how a run's trigger origin is read. */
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

/** Firing counts per outcome across the whole ledger. */
export async function getTriggerExecutionStats(): Promise<Record<string, number>> {
	const data = await call<Record<string, unknown> | null>(
		client.GET('/api/v1/trigger-executions/stats'),
	);
	const stats: Record<string, number> = {};
	for (const [outcome, value] of Object.entries(data ?? {})) {
		if (typeof value === 'number') {
			stats[outcome] = value;
		}
	}
	return stats;
}

export interface WebhookFireResult {
	status: string;
	detail: string;
}

export async function fireHook(name: string, payload: unknown): Promise<WebhookFireResult> {
	const data = requireData(
		await call<unknown>(
			client.POST('/api/v1/hooks/{name}', {
				params: { path: { name } },
				body: payload,
			}),
		),
		`Hook dispatch missing for ${name}`,
	);
	const d = typeof data === 'object' ? (data as Record<string, unknown>) : {};
	return {
		status: String(d.status ?? 'fired'),
		detail: String(d.detail ?? d.message ?? JSON.stringify(d).slice(0, 120)),
	};
}

/** Delete old trigger execution records, returning the removed count. */
export async function cleanupTriggerExecutions(olderThanDays = 30): Promise<number> {
	const data = requireData(
		await call<unknown>(
			client.POST('/api/v1/trigger-executions/cleanup', {
				body: { older_than: Date.now() - olderThanDays * 86400_000 },
			}),
		),
		'Trigger cleanup answered without a payload',
	);
	if (typeof data !== 'number') {
		throw new Error('Trigger cleanup answered with a non-numeric count');
	}
	return data;
}
