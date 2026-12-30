import type {
	AuditReport,
	Dependency,
	Diagnostic,
	ErrorAnalysis,
	EventRecord,
	Metric,
	PerfNode,
	QueryResult,
	Template,
} from '#lib/types/models';
import { minutesAgo } from './clock';

export const overviewMetrics: Metric[] = [
	{
		label: 'Running',
		value: '3',
		delta: '+1 vs 1h ago',
		tone: 'running',
		hint: 'Executions currently active',
	},
	{
		label: 'Completed 24h',
		value: '128',
		delta: '+12%',
		tone: 'success',
		hint: 'Successful executions today',
	},
	{
		label: 'Failed 24h',
		value: '9',
		delta: '-3',
		tone: 'danger',
		hint: 'Executions ending in failure',
	},
	{
		label: 'Paused',
		value: '2',
		delta: 'awaiting approval',
		tone: 'warning',
		hint: 'Waiting on human input',
	},
	{
		label: 'Queued',
		value: '4',
		tone: 'info',
		hint: 'Waiting for a worker lease',
	},
	{
		label: 'Median duration',
		value: '6m 12s',
		delta: '-8%',
		tone: 'neutral',
		hint: 'Across all workflows',
	},
];

export const templates: Template[] = [
	{
		id: 'tpl-1',
		name: 'HTTP Webhook Trigger',
		kind: 'trigger',
		category: 'integration',
		description: 'Start an execution from an inbound HTTP hook.',
		usage: 482,
		featured: true,
		tags: ['http', 'webhook'],
	},
	{
		id: 'tpl-2',
		name: 'Shell Task Node',
		kind: 'node',
		category: 'execution',
		description: 'Run a shell command with sandbox constraints.',
		usage: 1_204,
		featured: true,
		tags: ['shell'],
	},
	{
		id: 'tpl-3',
		name: 'LLM Completion Node',
		kind: 'node',
		category: 'ai',
		description: 'Call a model profile with templated prompts.',
		usage: 963,
		featured: true,
		tags: ['llm'],
	},
	{
		id: 'tpl-4',
		name: 'Approval Gate',
		kind: 'node',
		category: 'governance',
		description: 'Pause until a human approves or rejects.',
		usage: 318,
		featured: false,
		tags: ['approval'],
	},
	{
		id: 'tpl-5',
		name: 'Cron Schedule Trigger',
		kind: 'trigger',
		category: 'scheduling',
		description: 'Fire an execution on a cron expression.',
		usage: 274,
		featured: false,
		tags: ['cron'],
	},
	{
		id: 'tpl-6',
		name: 'Research Agent',
		kind: 'agent',
		category: 'agent',
		description: 'Autonomous loop with search and summarisation tools.',
		usage: 156,
		featured: true,
		tags: ['research'],
	},
	{
		id: 'tpl-7',
		name: 'Code Review Agent',
		kind: 'agent',
		category: 'agent',
		description: 'Review a diff and file structured findings.',
		usage: 209,
		featured: true,
		tags: ['review', 'code'],
	},
	{
		id: 'tpl-8',
		name: 'Incident Responder',
		kind: 'agent',
		category: 'agent',
		description: 'Triage alerts and draft remediation steps.',
		usage: 87,
		featured: false,
		tags: ['incident'],
	},
	{
		id: 'tpl-9',
		name: 'Nightly Release Pipeline',
		kind: 'workflow',
		category: 'delivery',
		description: 'Build, test, gate and stage a release bundle.',
		usage: 64,
		featured: true,
		tags: ['release'],
	},
	{
		id: 'tpl-10',
		name: 'Warehouse Sync Pipeline',
		kind: 'workflow',
		category: 'data',
		description: 'Replicate upstream datasets with retry and backfill.',
		usage: 41,
		featured: false,
		tags: ['etl'],
	},
];

export const queryResult: QueryResult = {
	columns: ['execution_id', 'workflow', 'status', 'duration_ms', 'failed_nodes'],
	rows: [
		{
			execution_id: 'exec-7f31c2a9',
			workflow: 'Release Train',
			status: 'running',
			duration_ms: 840_000,
			failed_nodes: 0,
		},
		{
			execution_id: 'exec-5b0d4417',
			workflow: 'Incident Triage',
			status: 'paused',
			duration_ms: 3_120_000,
			failed_nodes: 1,
		},
		{
			execution_id: 'exec-9ac2e01d',
			workflow: 'Data Sync',
			status: 'completed',
			duration_ms: 960_000,
			failed_nodes: 0,
		},
		{
			execution_id: 'exec-2f8b1170',
			workflow: 'Release Train',
			status: 'failed',
			duration_ms: 540_000,
			failed_nodes: 2,
		},
		{
			execution_id: 'exec-41dd9c08',
			workflow: 'Model Evaluation',
			status: 'completed',
			duration_ms: 3_120_000,
			failed_nodes: 0,
		},
		{
			execution_id: 'exec-6d54b0a2',
			workflow: 'Model Evaluation',
			status: 'running',
			duration_ms: 360_000,
			failed_nodes: 0,
		},
		{
			execution_id: 'exec-8e21fa63',
			workflow: 'Incident Triage',
			status: 'cancelled',
			duration_ms: 240_000,
			failed_nodes: 0,
		},
		{
			execution_id: 'exec-c07b3e55',
			workflow: 'Data Sync',
			status: 'queued',
			duration_ms: null,
			failed_nodes: 0,
		},
	],
	elapsedMs: 42,
	truncated: false,
};

export const auditReports: AuditReport[] = [
	{
		id: 'audit-1',
		executionId: 'exec-7f31c2a9',
		generatedAt: minutesAgo(1),
		status: 'completed',
		nodes: 24,
		durationMs: 840_000,
		toolCalls: 61,
		llmCalls: 8,
	},
	{
		id: 'audit-2',
		executionId: 'exec-41dd9c08',
		generatedAt: minutesAgo(408),
		status: 'completed',
		nodes: 31,
		durationMs: 3_120_000,
		toolCalls: 128,
		llmCalls: 42,
	},
	{
		id: 'audit-3',
		executionId: 'exec-9ac2e01d',
		generatedAt: minutesAgo(164),
		status: 'completed',
		nodes: 18,
		durationMs: 960_000,
		toolCalls: 34,
		llmCalls: 2,
	},
	{
		id: 'audit-4',
		executionId: 'exec-2f8b1170',
		generatedAt: minutesAgo(311),
		status: 'failed',
		nodes: 24,
		durationMs: 540_000,
		toolCalls: 47,
		llmCalls: 6,
	},
	{
		id: 'audit-5',
		executionId: 'exec-8e21fa63',
		generatedAt: minutesAgo(696),
		status: 'cancelled',
		nodes: 12,
		durationMs: 240_000,
		toolCalls: 9,
		llmCalls: 1,
	},
];

export const errorAnalyses: ErrorAnalysis[] = [
	{
		id: 'err-1',
		category: 'registry-unavailable',
		rootCause: 'Artifact registry returned 503 while publishing the bundle',
		occurrences: 6,
		firstSeen: minutesAgo(3_200),
		lastSeen: minutesAgo(311),
		status: 'failed',
		similar: ['err-2', 'err-4'],
	},
	{
		id: 'err-2',
		category: 'timeout',
		rootCause: 'Integration suite exceeded the 300s node budget',
		occurrences: 4,
		firstSeen: minutesAgo(2_400),
		lastSeen: minutesAgo(880),
		status: 'failed',
		similar: ['err-1'],
	},
	{
		id: 'err-3',
		category: 'invalid-params',
		rootCause: 'Template parameter target_version missing at validation',
		occurrences: 11,
		firstSeen: minutesAgo(1_500),
		lastSeen: minutesAgo(75),
		status: 'pending',
		similar: [],
	},
	{
		id: 'err-4',
		category: 'permission-denied',
		rootCause: 'Tool fs.write blocked outside the workspace root',
		occurrences: 2,
		firstSeen: minutesAgo(900),
		lastSeen: minutesAgo(860),
		status: 'failed',
		similar: ['err-1'],
	},
	{
		id: 'err-5',
		category: 'rate-limited',
		rootCause: 'Provider quota exhausted mid sweep',
		occurrences: 8,
		firstSeen: minutesAgo(600),
		lastSeen: minutesAgo(120),
		status: 'recovered',
		similar: [],
	},
];

/**
 * Per-node-type performance as `/analysis/stats/top-node-types` reports it:
 * rows aggregate the duration histogram by node type and `share` is the
 * fraction of recorded calls, not of total time.
 */
export const perfNodes: PerfNode[] = [
	{
		nodeType: 'SCRIPT',
		calls: 322,
		avgMs: 900,
		p95Ms: 2_400,
		share: 0.44,
	},
	{
		nodeType: 'LLM',
		calls: 214,
		avgMs: 6_800,
		p95Ms: 14_200,
		share: 0.29,
	},
	{
		nodeType: 'HTTP',
		calls: 130,
		avgMs: 350,
		p95Ms: 1_200,
		share: 0.18,
	},
	{
		nodeType: 'AGENT_LOOP',
		calls: 48,
		avgMs: 15_400,
		p95Ms: 41_000,
		share: 0.07,
	},
	{
		nodeType: 'APPROVAL',
		calls: 12,
		avgMs: 60_000,
		p95Ms: 180_000,
		share: 0.02,
	},
];

export const events: EventRecord[] = [
	{
		id: 'evt-1',
		type: 'execution.started',
		source: 'exec-7f31c2a9',
		at: minutesAgo(14),
		executionId: 'exec-7f31c2a9',
		payload: '{"trigger":"nightly-build","producer_source":"schedule"}',
	},
	{
		id: 'evt-2',
		type: 'node.completed',
		source: 'checkout',
		at: minutesAgo(13),
		executionId: 'exec-7f31c2a9',
		payload: '{"node":"checkout","duration_ms":18000}',
	},
	{
		id: 'evt-3',
		type: 'node.completed',
		source: 'install',
		at: minutesAgo(11),
		executionId: 'exec-7f31c2a9',
		payload: '{"node":"install","duration_ms":62000}',
	},
	{
		id: 'evt-4',
		type: 'node.completed',
		source: 'build-bundle',
		at: minutesAgo(9),
		executionId: 'exec-7f31c2a9',
		payload: '{"node":"build-bundle","duration_ms":188000}',
	},
	{
		id: 'evt-5',
		type: 'node.started',
		source: 'integration-test',
		at: minutesAgo(4),
		executionId: 'exec-7f31c2a9',
		payload: '{"node":"integration-test","shards":4}',
	},
	{
		id: 'evt-6',
		type: 'approval.requested',
		source: 'approval.request',
		at: minutesAgo(2),
		executionId: 'exec-7f31c2a9',
		payload: '{"kind":"publish","approver":"on-call"}',
	},
	{
		id: 'evt-7',
		type: 'loop.iteration',
		source: 'loop-3c1f8ab2',
		at: minutesAgo(3),
		executionId: null,
		payload: '{"iteration":7,"tokens":42180}',
	},
	{
		id: 'evt-8',
		type: 'tool.invoked',
		source: 'shell.exec',
		at: minutesAgo(19),
		executionId: null,
		payload: '{"tool":"shell.exec","duration_ms":91000}',
	},
	{
		id: 'evt-9',
		type: 'checkpoint.created',
		source: 'cp-3',
		at: minutesAgo(6),
		executionId: 'exec-7f31c2a9',
		payload: '{"sequence":3,"kind":"state"}',
	},
	{
		id: 'evt-10',
		type: 'trigger.fired',
		source: 'hook:upstream-commit',
		at: minutesAgo(2),
		executionId: 'exec-c07b3e55',
		payload: '{"repo":"wf-agent","branch":"main"}',
	},
	{
		id: 'evt-11',
		type: 'execution.queued',
		source: 'exec-c07b3e55',
		at: minutesAgo(2),
		executionId: 'exec-c07b3e55',
		payload: '{"workflow":"wf-data-sync"}',
	},
	{
		id: 'evt-12',
		type: 'execution.failed',
		source: 'exec-2f8b1170',
		at: minutesAgo(311),
		executionId: 'exec-2f8b1170',
		payload: '{"node":"publish-artifact","reason":"registry 503"}',
	},
];

export const dependencies: Dependency[] = [
	{
		id: 'dep-1',
		caller: 'wf-release-train',
		callee: 'wf-doc-pipeline',
		kind: 'workflow',
		calls: 46,
		lastCalledAt: minutesAgo(120),
	},
	{
		id: 'dep-2',
		caller: 'wf-release-train',
		callee: 'wf-cost-report',
		kind: 'workflow',
		calls: 12,
		lastCalledAt: minutesAgo(880),
	},
	{
		id: 'dep-3',
		caller: 'wf-incident-triage',
		callee: 'tool-http',
		kind: 'tool',
		calls: 318,
		lastCalledAt: minutesAgo(22),
	},
	{
		id: 'dep-4',
		caller: 'wf-data-sync',
		callee: 'script-seed',
		kind: 'script',
		calls: 62,
		lastCalledAt: minutesAgo(240),
	},
	{
		id: 'dep-5',
		caller: 'loop-3c1f8ab2',
		callee: 'skill-review',
		kind: 'skill',
		calls: 9,
		lastCalledAt: minutesAgo(31),
	},
];

export const diagnostics: Diagnostic[] = [
	{
		name: 'API',
		status: 'healthy',
		value: 'ok',
		detail: 'Serving 390 routes, p95 42ms',
	},
	{
		name: 'Storage',
		status: 'healthy',
		value: '14.2 GB',
		detail: 'Growth 320 MB in the last 24h',
	},
	{
		name: 'Event bus',
		status: 'degraded',
		value: 'lag 1.2k',
		detail: 'Consumer group checkpoint-writer is behind',
	},
	{
		name: 'Scheduler',
		status: 'healthy',
		value: '4 pending',
		detail: 'Next fire in 00:14:22',
	},
	{
		name: 'Sandbox',
		status: 'healthy',
		value: '8 pools',
		detail: 'No isolation violations recorded',
	},
	{
		name: 'Provider quota',
		status: 'warning',
		value: '82%',
		detail: 'Anthropic organisation quota nearing limit',
	},
];

/**
 * Code-context service verdict as the system endpoint reports it. Preview
 * serves this so the ops tab shows a populated panel instead of an empty
 * card; the shape mirrors the server payload (snake_case after conversion).
 */
export const codeContextDiagnostic = {
	enabled: true,
	usable: true,
	summary: 'service is usable (project 3 state: ready)',
	service: {
		enabled: true,
		transportMode: 'managed',
		supplyMode: 'managed',
		endpoint: 'http://127.0.0.1:9123',
		health: { reachable: true, healthy: true, vectors: true, bm25: true, embedding: true },
		healthAgeMs: 1200,
		project: {
			state: 'ready',
			projectId: 3,
			lastIndexed: '2026-01-01T00:00:00Z',
		},
		availability: { fold: true, navigation: true, keyword: true, semantic: true },
		sidecar: { phase: 'ready', restarts: 0, pid: 4821 },
	},
};

/**
 * Integration status report as `/system/integrations` reports it: one entry
 * per external integration in the backend's fixed order. Preview keeps the
 * browser row degraded so the UI exercises the degraded rendering, not just
 * healthy and disabled rows.
 */
export const integrationReport = {
	items: [
		{
			id: 'code_context',
			name: 'Code context',
			enabled: true,
			ready: true,
			degraded: false,
			blocking: false,
			summary: 'service is usable (project 3 state: ready)',
		},
		{
			id: 'computer',
			name: 'Computer use',
			enabled: true,
			ready: true,
			degraded: false,
			blocking: false,
			summary: '8 computer tools registered',
		},
		{
			id: 'browser',
			name: 'Browser use',
			enabled: true,
			ready: false,
			degraded: true,
			blocking: false,
			summary: 'enabled but degraded: continuing without browser tools',
			detail: 'HandshakeFailed: ego-browser probe timed out after 3000 ms',
		},
		{
			id: 'remote_tool',
			name: 'Remote tool',
			enabled: true,
			ready: true,
			degraded: false,
			blocking: false,
			summary: '12 remote tools registered (mcp-http)',
		},
	],
	pluginBackends: [
		{
			pluginId: 'code-tools',
			backend: 'jira',
			transport: 'endpoint',
			endpoint: 'https://jira.example.com',
			managed: false,
			running: true,
			detail: null,
			toolPrefix: 'jira_',
			timeoutMs: 5000,
			riskLevel: null,
		},
		{
			pluginId: 'code-tools',
			backend: 'legacy-bridge',
			transport: 'subprocess',
			endpoint: 'http://127.0.0.1:43111',
			managed: true,
			running: false,
			detail: 'did not become ready within 5000 ms',
			toolPrefix: 'legacy_',
			timeoutMs: 5000,
			riskLevel: 'read_only',
		},
	],
	summary: 'degraded: Browser use unavailable, plugin backend legacy-bridge unavailable',
};

/**
 * Dead-letter list for the code-context maintenance card. One acknowledged
 * module exercises the acknowledged badge, one pending module the retry
 * actions; the second file keeps the retry-all path meaningful.
 */
export const deadLetterList = {
	project_id: 3,
	files: [
		{
			file_path: 'src/lib/services/deploy.ts',
			version: 7,
			updated_at: minutesAgo(42),
			modules: [
				{
					module: 'embedding',
					retry_count: 3,
					error_code: 'EMBED_TIMEOUT',
					error_message: 'embedding request timed out',
					truncated: false,
					acknowledged: false,
				},
				{
					module: 'summary',
					retry_count: 2,
					error_code: null,
					error_message: null,
					truncated: true,
					acknowledged: true,
				},
			],
		},
		{
			file_path: 'src/lib/api/workspace.ts',
			version: 7,
			updated_at: minutesAgo(18),
			modules: [
				{
					module: 'relation',
					retry_count: 1,
					error_code: 'RELATION_PARSE',
					error_message: 'symbol relation parse failed',
					truncated: false,
					acknowledged: false,
				},
			],
		},
	],
};
