import { client } from '#lib/api/client';
import { call, extractCursorPage } from '#lib/api/envelope';
import type { CursorPageResult } from '#lib/api/envelope';
import type { EventRecord, Dependency, Diagnostic } from '#lib/types/models';
import { parseHookEventSummary } from '#lib/utils/hook-event';

export { parseHookEventSummary } from '#lib/utils/hook-event';

interface EventDto {
	id?: string;
	type?: string;
	source?: string;
	at?: string;
	timestamp?: string | number;
	event_name?: string | null;
	execution_id?: string | null;
	executionId?: string | null;
	payload?: string | Record<string, unknown>;
	metadata?: Record<string, unknown> | null;
}

interface DependencyDto {
	id?: string;
	caller?: string;
	callee?: string;
	kind?: string;
	calls?: number;
	call_count?: number;
	last_called_at?: string;
	lastCalledAt?: string;
}

interface HealthDto {
	ready?: boolean;
	storage?: string;
	persistence?: Record<string, unknown>;
}

interface InfoDto {
	apiVersion?: string;
	version?: string;
	name?: string;
}

/** Expected backend protocol version. Development phase locks to v1. */
export const EXPECTED_API_VERSION = 'v1';

interface StorageDiagnoseDto {
	name?: string;
	status?: string;
	value?: string | number;
	detail?: string;
}

function asRecord(value: unknown): Record<string, unknown> | null {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

function toEvent(d: EventDto): EventRecord {
	const metadata = asRecord(d.metadata) ?? asRecord(d.payload);
	const payloadRaw = d.payload;
	const payloadStr =
		typeof payloadRaw === 'string'
			? payloadRaw
			: metadata
				? JSON.stringify(metadata, null, 2)
				: '';
	const atRaw = d.at ?? d.timestamp ?? '';
	return {
		id: d.id ?? '',
		type: d.type ?? '',
		source: d.source ?? d.event_name ?? '',
		at: typeof atRaw === 'number' ? new Date(atRaw).toISOString() : String(atRaw),
		executionId: d.execution_id ?? d.executionId ?? null,
		payload: payloadStr,
		hook: d.type === 'HOOK_TRIGGERED' ? parseHookEventSummary(metadata) : null,
	};
}

function toDependency(d: DependencyDto): Dependency {
	return {
		id: d.id ?? `${d.caller ?? ''}->${d.callee ?? ''}`,
		caller: d.caller ?? '',
		callee: d.callee ?? '',
		kind: d.kind ?? '',
		calls: d.calls ?? d.call_count ?? 0,
		lastCalledAt: d.last_called_at ?? d.lastCalledAt ?? '',
	};
}

function toDiagnosticFromHealth(h: HealthDto): Diagnostic[] {
	const list: Diagnostic[] = [];
	list.push({
		name: 'ready',
		status: h.ready ? 'healthy' : 'degraded',
		value: String(h.ready),
		detail: h.storage ?? '',
	});
	if (h.persistence && typeof h.persistence === 'object') {
		for (const [name, value] of Object.entries(h.persistence)) {
			list.push({
				name: `persistence.${name}`,
				status: 'info',
				value: String(value),
				detail: '',
			});
		}
	}
	return list;
}

export async function listEvents(params?: {
	limit?: number;
	cursor?: string;
	executionId?: string;
	workflowId?: string;
	agentLoopId?: string;
	/** Comma-separated event type names; absent lists every type. */
	eventTypes?: string;
}): Promise<CursorPageResult<EventRecord>> {
	const data = await call<unknown>(
		client.GET('/api/v1/events', {
			params: {
				query: {
					limit: params?.limit,
					cursor: params?.cursor,
					execution_id: params?.executionId,
					workflow_id: params?.workflowId,
					agent_loop_id: params?.agentLoopId,
					event_types: params?.eventTypes || undefined,
				},
			},
		}),
	);
	const page = extractCursorPage<EventDto>(data);
	return { ...page, items: page.items.map(toEvent) };
}

export async function getEventSize(): Promise<number> {
	const data = await call<unknown>(client.GET('/api/v1/events/size'));
	if (typeof data === 'number') return data;
	if (data && typeof data === 'object' && 'size' in (data as object)) {
		return Number((data as { size?: number }).size ?? 0);
	}
	return 0;
}

/** Purges the whole event store (the only deletion granularity the API offers). */
export async function deleteAllEvents(): Promise<void> {
	await call<unknown>(
		client.DELETE('/api/v1/events', {
			params: { query: { force: true } },
		}),
	);
}

/** Liveness probe for the sidebar indicator. */
export async function getHealth(): Promise<boolean> {
	try {
		const data = await call<{ ready?: boolean }>(client.GET('/health'));
		return data?.ready !== false;
	} catch {
		return false;
	}
}

/** Fetch backend protocol info. Returns null when unreachable. */
export async function getApiInfo(): Promise<InfoDto | null> {
	try {
		return await call<InfoDto>(client.GET('/api/v1/info'));
	} catch {
		return null;
	}
}

/** Check backend protocol compatibility. Null means unreachable; a missing
 * version field counts as incompatible so misconfigurations fail closed. */
export async function checkApiVersion(): Promise<boolean | null> {
	const info = await getApiInfo();
	if (!info) return null;
	if (!info.apiVersion) return false;
	return info.apiVersion === EXPECTED_API_VERSION;
}

export async function listDependencies(): Promise<Dependency[]> {
	const data = await call<unknown>(client.GET('/api/v1/dependencies/audit'));
	if (Array.isArray(data)) {
		return (data as DependencyDto[]).map(toDependency);
	}
	return [];
}

export async function getDiagnostics(): Promise<Diagnostic[]> {
	const results = await Promise.allSettled([
		call<HealthDto>(client.GET('/health')),
		call<unknown>(client.GET('/api/v1/storage/diagnose')),
		call<unknown>(client.GET('/api/v1/storage/stats')),
	]);

	const diagnostics: Diagnostic[] = [];

	// /health
	if (results[0].status === 'fulfilled') {
		diagnostics.push(...toDiagnosticFromHealth(results[0].value));
	} else {
		diagnostics.push({
			name: 'health',
			status: 'unknown',
			value: 'unreachable',
			detail: 'Failed to fetch /health endpoint',
		});
	}

	// /storage/diagnose returns a list
	if (results[1].status === 'fulfilled') {
		const data = results[1].value;
		if (Array.isArray(data)) {
			for (const item of data as StorageDiagnoseDto[]) {
				diagnostics.push({
					name: item.name ?? '',
					status: item.status ?? 'info',
					value: String(item.value ?? ''),
					detail: item.detail ?? '',
				});
			}
		}
	}

	// /storage/stats — surface as a single aggregated entry
	if (results[2].status === 'fulfilled') {
		const data = results[2].value;
		if (data && typeof data === 'object') {
			diagnostics.push({
				name: 'storage.stats',
				status: 'info',
				value: JSON.stringify(data).slice(0, 120),
				detail: '',
			});
		}
	}

	return diagnostics;
}
