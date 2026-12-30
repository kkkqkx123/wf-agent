import { client, downloadFile } from '#lib/api/client';
import { call, extractPage } from '#lib/api/envelope';
import type {
	QueryResult,
	AuditReport,
	ErrorAnalysis,
	Metric,
	PerfNode,
	Template,
	EventRecord,
	Dependency,
	Diagnostic,
} from '#lib/types/models';
import { parseHookEventSummary } from '#lib/utils/hook-event';

type QueryRow = Record<string, string | number | null>;

interface PerfNodeDto {
	node_type?: string;
	calls?: number;
	avg_ms?: number;
	p95_ms?: number;
	share?: number;
}

function toPerfNode(d: PerfNodeDto): PerfNode {
	return {
		nodeType: d.node_type ?? '',
		calls: d.calls ?? 0,
		avgMs: d.avg_ms ?? 0,
		p95Ms: d.p95_ms ?? 0,
		share: d.share ?? 0,
	};
}

/**
 * Run an ad-hoc filter/query against the backend. The actual body shape
 * matches QueryBody from schema.d.ts: expressions + filters + limit + offset.
 */
export async function runQuery(params: {
	filters?: Record<string, unknown>;
	expressions?: Record<string, unknown>[];
	limit?: number;
	offset?: number;
}): Promise<QueryResult> {
	const body = {
		filters: params.filters ?? null,
		expressions: params.expressions ?? [],
		limit: params.limit ?? 50,
		offset: params.offset ?? 0,
	};
	const data = await call<unknown>(client.POST('/api/v1/query', { body }));

	if (data && typeof data === 'object') {
		const d = data as Record<string, unknown>;
		const columns = (d.columns as string[] | undefined) ?? [];
		const rowsRaw = (d.rows as unknown[] | undefined) ?? [];
		const rows = rowsRaw.map((r) => {
			const obj: Record<string, string | number | null> = {};
			if (r && typeof r === 'object') {
				for (const [k, v] of Object.entries(r as object)) {
					if (v === null || typeof v === 'string' || typeof v === 'number') {
						obj[k] = v;
					} else if (typeof v === 'boolean') {
						obj[k] = String(v);
					} else {
						obj[k] = JSON.stringify(v);
					}
				}
			}
			return obj;
		}) as QueryRow[];
		const elapsedMs = Number(d.elapsed_ms ?? d.elapsedMs ?? 0);
		const truncated = Boolean(d.truncated);
		return { columns, rows, elapsedMs, truncated };
	}
	return { columns: [], rows: [], elapsedMs: 0, truncated: false };
}

/** Overview metric cards backed by the analysis stats aggregator. */
export async function getOverviewMetrics(): Promise<Metric[]> {
	const data = await call<unknown>(client.GET('/api/v1/analysis/stats'));
	const rows: Metric[] = [];
	if (data && typeof data === 'object' && !Array.isArray(data)) {
		for (const [label, value] of Object.entries(data as Record<string, unknown>)) {
			if (typeof value === 'number' || typeof value === 'string') {
				rows.push({ label, value: String(value), tone: 'info' });
			}
			if (rows.length >= 4) break;
		}
	}
	return rows;
}

/** Template library served through the template registry routes. */
export async function listInsightTemplates(): Promise<Template[]> {
	const { listTemplates } = await import('#lib/services/templates');
	return listTemplates({ kind: 'all' });
}

/**
 * Last query result placeholder. Live ad-hoc queries go through runQuery;
 * the Query tab starts empty until the user runs a statement.
 */
export async function getQueryResult(): Promise<QueryResult> {
	return { columns: [], rows: [], elapsedMs: 0, truncated: false };
}

/**
 * Global error analysis.
 *
 * NOTE: The backend exposes per-execution analysis
 * (`GET /api/v1/executions/{id}/error-analysis/advanced`) but no global
 * aggregator. Returns an empty list until the aggregator lands.
 */
export async function listErrorAnalyses(): Promise<ErrorAnalysis[]> {
	return [];
}

/**
 * Global audit reports.
 *
 * NOTE: The backend only exposes per-execution audit endpoints
 * (`GET /api/v1/executions/{id}/audit/report`), with no global aggregator yet.
 * Returns an empty list until that aggregator lands.
 */
export async function listInsightAuditReports(): Promise<AuditReport[]> {
	return [];
}

/**
 * Fetch per-node-type performance stats via the top-node-types endpoint.
 */
export async function listPerformanceNodes(): Promise<PerfNode[]> {
	const data = await call<unknown>(client.GET('/api/v1/analysis/stats/top-node-types'));
	if (Array.isArray(data)) {
		return (data as PerfNodeDto[]).map(toPerfNode);
	}
	return [];
}

interface InsightEventDto {
	id?: string;
	type?: string;
	source?: string;
	at?: string;
	timestamp?: string;
	execution_id?: string | null;
	executionId?: string | null;
	payload?: string | Record<string, unknown>;
}

interface InsightDependencyDto {
	id?: string;
	caller?: string;
	callee?: string;
	kind?: string;
	calls?: number;
	call_count?: number;
	last_called_at?: string;
	lastCalledAt?: string;
}

interface InsightHealthDto {
	ready?: boolean;
	storage?: string;
	persistence?: Record<string, unknown>;
}

function toInsightEvent(d: InsightEventDto): EventRecord {
	const payload = d.payload;
	const metadata =
		payload && typeof payload === 'object' && !Array.isArray(payload)
			? ((payload as Record<string, unknown>).metadata ?? payload)
			: null;
	return {
		id: d.id ?? '',
		type: d.type ?? '',
		source: d.source ?? '',
		at: d.at ?? d.timestamp ?? '',
		executionId: d.execution_id ?? d.executionId ?? null,
		payload: typeof payload === 'string' ? payload : payload ? JSON.stringify(payload) : '',
		hook: d.type === 'HOOK_TRIGGERED' ? parseHookEventSummary(metadata) : null,
	};
}

function toInsightDependency(d: InsightDependencyDto): Dependency {
	return {
		id: d.id ?? `${d.caller ?? ''}->${d.callee ?? ''}`,
		caller: d.caller ?? '',
		callee: d.callee ?? '',
		kind: d.kind ?? '',
		calls: d.calls ?? d.call_count ?? 0,
		lastCalledAt: d.last_called_at ?? d.lastCalledAt ?? '',
	};
}

/** Event stream backed by the event store. */
export async function listInsightEvents(): Promise<EventRecord[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/events', { params: { query: { limit: 100 } } }),
	);
	return extractPage<InsightEventDto>(data).items.map(toInsightEvent);
}

/** Dependency audit backed by the dependency auditor. */
export async function listInsightDependencies(): Promise<Dependency[]> {
	const data = await call<unknown>(client.GET('/api/v1/dependencies/audit'));
	const items = Array.isArray(data)
		? (data as InsightDependencyDto[])
		: extractPage<InsightDependencyDto>(data).items;
	return items.map(toInsightDependency);
}

/**
 * Code-context service verdict: one row answering whether the service can be
 * used right now and, if not, why. The server view is read-only, so polling it
 * costs nothing.
 */
export async function getCodeContextDiagnostic(): Promise<Diagnostic> {
	const view = await call<{
		enabled?: boolean;
		usable?: boolean;
		summary?: string;
	} | null>(client.GET('/api/v1/system/code-context'));
	const enabled = Boolean(view?.enabled);
	const usable = Boolean(view?.usable);
	return {
		name: 'Code context',
		status: !enabled ? 'info' : usable ? 'healthy' : 'degraded',
		value: !enabled ? 'disabled' : usable ? 'usable' : 'unavailable',
		detail: view?.summary ?? '',
	};
}

interface IntegrationStatusDto {
	id?: string;
	name?: string;
	enabled?: boolean;
	ready?: boolean;
	degraded?: boolean;
	blocking?: boolean;
	summary?: string;
	detail?: string | null;
}

/** One plugin-declared integration backend. Field names mirror the server
 * payload (camelCase via serde rename). */
export interface PluginBackendStatusDto {
	plugin_id: string;
	backend: string;
	transport: string;
	endpoint?: string | null;
	managed: boolean;
	running: boolean;
	detail?: string | null;
	tool_prefix: string;
	timeout_ms: number;
	risk_level?: string | null;
}

interface IntegrationReportDto {
	plugin_backends?: PluginBackendStatusDto[];
	items?: IntegrationStatusDto[];
	summary?: string;
}

/**
 * Map one server-side integration entry to the operator-facing row. A
 * blocking hard dependency keeps the degraded color so the whole report stays
 * scannable, but its value spells out "blocking" and the detail names the
 * failure, per the enablement semantics the backend reports.
 */
export function toIntegrationDiagnostic(item: IntegrationStatusDto): Diagnostic {
	const blocking = Boolean(item.blocking);
	const degraded = Boolean(item.degraded) || blocking;
	const enabled = Boolean(item.enabled);
	const detail = [item.summary, item.detail].filter((part) => part && part.length > 0).join(' — ');
	return {
		name: item.name ?? item.id ?? '',
		status: !enabled ? 'info' : degraded ? 'degraded' : 'healthy',
		value: !enabled ? 'disabled' : item.ready ? 'ready' : blocking ? 'blocking' : 'degraded',
		detail,
	};
}

/**
 * Unified external-integration status: one read over the aggregation endpoint
 * instead of recombining /health and the code-context diagnostic.
 */
export async function listIntegrationStatus(): Promise<Diagnostic[]> {
	const report = await call<IntegrationReportDto | null>(client.GET('/api/v1/system/integrations'));
	const items = Array.isArray(report?.items) ? report.items : [];
	return items.map(toIntegrationDiagnostic);
}

/**
 * Plugin-declared integration backends as the runtime supervisor last
 * published them; empty while no plugin backend is active.
 */
export async function listPluginBackends(): Promise<PluginBackendStatusDto[]> {
	const report = await call<IntegrationReportDto | null>(client.GET('/api/v1/system/integrations'));
	return Array.isArray(report?.plugin_backends) ? report.plugin_backends : [];
}

/** One pipeline module that gave up on a file. Field names mirror the
 * server payload (serde snake_case), like the diagnostic DTOs above. */
export interface DeadLetterModule {
	module: string;
	retry_count: number;
	error_code?: string | null;
	error_message?: string | null;
	truncated: boolean;
	acknowledged: boolean;
}

/** One dead-lettered file. */
export interface DeadLetterFile {
	file_path: string;
	version: number;
	modules: DeadLetterModule[];
	updated_at: string;
}

/** Outcome of one operator action over dead letters. */
export interface DeadLetterAction {
	success: boolean;
	affected: number;
	message: string;
}

/**
 * Queue a full code-context reindex. This is an explicit operator action: the
 * server refuses it while the service is unavailable, and the toast surfaces
 * that refusal verbatim.
 */
export async function reindexCodeContext(): Promise<Diagnostic> {
	const view = await call<{
		enabled?: boolean;
		usable?: boolean;
		summary?: string;
	} | null>(client.POST('/api/v1/system/code-context/reindex'));
	const enabled = Boolean(view?.enabled);
	const usable = Boolean(view?.usable);
	return {
		name: 'Code context',
		status: !enabled ? 'info' : usable ? 'healthy' : 'degraded',
		value: !enabled ? 'disabled' : usable ? 'usable' : 'unavailable',
		detail: view?.summary ?? '',
	};
}

/** Dead-lettered files of the workspace project, newest update first. */
export async function listDeadLetters(): Promise<DeadLetterFile[]> {
	const data = await call<{ files?: DeadLetterFile[] } | null>(
		client.GET('/api/v1/system/code-context/dead-letters'),
	);
	return Array.isArray(data?.files) ? data.files : [];
}
/** Retry dead letters; an empty list retries every pending candidate. */
export async function retryDeadLetters(files: string[]): Promise<DeadLetterAction> {
	return call<DeadLetterAction>(
		client.POST('/api/v1/system/code-context/dead-letters/retry', { body: { files } }),
	);
}

/** Acknowledge one dead letter; an omitted module acknowledges all of them. */
export async function acknowledgeDeadLetter(
	filePath: string,
	module?: string,
): Promise<DeadLetterAction> {
	return call<DeadLetterAction>(
		client.POST('/api/v1/system/code-context/dead-letters/acknowledge', {
			body: { file_path: filePath, module: module ?? null },
		}),
	);
}

/** Diagnostics aggregated from health and storage probes. */
export async function listInsightDiagnostics(): Promise<Diagnostic[]> {
	const results = await Promise.allSettled([
		call<InsightHealthDto>(client.GET('/health')),
		call<unknown>(client.GET('/api/v1/storage/diagnose')),
		call<unknown>(client.GET('/api/v1/storage/stats')),
		call<unknown>(client.GET('/api/v1/system/code-context')),
	]);
	const diagnostics: Diagnostic[] = [];
	if (results[0].status === 'fulfilled') {
		const health = results[0].value;
		diagnostics.push({
			name: 'ready',
			status: health?.ready ? 'healthy' : 'degraded',
			value: String(health?.ready),
			detail: health?.storage ?? '',
		});
		if (health?.persistence && typeof health.persistence === 'object') {
			for (const [name, value] of Object.entries(health.persistence)) {
				diagnostics.push({
					name: `persistence.${name}`,
					status: 'info',
					value: String(value),
					detail: '',
				});
			}
		}
	}
	if (results[1].status === 'fulfilled' && Array.isArray(results[1].value)) {
		for (const item of results[1].value as Array<{
			name?: string;
			status?: string;
			value?: string | number;
			detail?: string;
		}>) {
			diagnostics.push({
				name: item.name ?? '',
				status: item.status ?? 'info',
				value: String(item.value ?? ''),
				detail: item.detail ?? '',
			});
		}
	}
	if (
		results[2].status === 'fulfilled' &&
		results[2].value &&
		typeof results[2].value === 'object'
	) {
		diagnostics.push({
			name: 'storage.stats',
			status: 'info',
			value: JSON.stringify(results[2].value).slice(0, 120),
			detail: '',
		});
	}
	if (results[3].status === 'fulfilled') {
		const view = results[3].value as {
			enabled?: boolean;
			usable?: boolean;
			summary?: string;
		} | null;
		const enabled = Boolean(view?.enabled);
		const usable = Boolean(view?.usable);
		diagnostics.push({
			name: 'Code context',
			status: !enabled ? 'info' : usable ? 'healthy' : 'degraded',
			value: !enabled ? 'disabled' : usable ? 'usable' : 'unavailable',
			detail: view?.summary ?? '',
		});
	}
	return diagnostics;
}

/** Run a query export and trigger a browser download of the result file. */
export async function exportQuery(params: {
	expressions: Record<string, unknown>[];
	format?: 'json' | 'csv';
	limit?: number;
}): Promise<void> {
	const format = params.format ?? 'csv';
	await downloadFile('/api/v1/query/export?download=true', `query-export.${format}`, {
		method: 'POST',
		body: {
			expressions: params.expressions,
			format,
			limit: params.limit,
		},
	});
}
