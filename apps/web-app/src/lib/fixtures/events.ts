import { minutesAgo } from './clock';

/**
 * Preview event rows in the backend `BaseEvent` wire shape (camelCase
 * here; the mock route converts to snake_case). The HOOK_TRIGGERED rows
 * carry the audit metadata the engine publishes: fired points as a
 * list, the aggregated outcome and the gate-blocked flag.
 */
export interface EventFixtureRow {
	id: string;
	type: string;
	timestamp: string;
	eventName?: string;
	executionId?: string;
	workflowId?: string;
	agentLoopId?: string;
	metadata?: Record<string, unknown>;
}

export const eventFixtureRows: EventFixtureRow[] = [
	{
		id: 'evt-hook-1',
		type: 'HOOK_TRIGGERED',
		timestamp: minutesAgo(3),
		executionId: 'exec-7f31c2a9',
		workflowId: 'release-train',
		metadata: {
			hookType: ['AFTER_TOOL_CALL'],
			eventCategory: 'observable',
			triggerClosed: false,
			hookCount: 1,
			handlers: [{ name: 'audit-log', outcome: 'continue' }],
			outcome: 'continue',
			blocked: false,
			durationMs: 12,
		},
	},
	{
		id: 'evt-hook-2',
		type: 'HOOK_TRIGGERED',
		timestamp: minutesAgo(8),
		executionId: 'exec-7f31c2a9',
		workflowId: 'release-train',
		metadata: {
			hookType: ['BEFORE_EXECUTE'],
			eventCategory: 'observable',
			triggerClosed: true,
			hookCount: 1,
			handlers: [
				{
					name: 'change-freeze',
					outcome: 'vetoed',
					vetoReason: 'deploy freeze is active',
				},
			],
			outcome: 'vetoed',
			blocked: true,
			durationMs: 4,
		},
	},
	{
		id: 'evt-fire-1',
		type: 'NODE_CUSTOM_EVENT',
		timestamp: minutesAgo(14),
		eventName: 'nightly-build',
		metadata: {
			source: 'schedule',
			fireId: 'nightly-build:1786123200',
			firedAt: 1786123200000,
		},
	},
	{
		id: 'evt-run-1',
		type: 'WORKFLOW_EXECUTION_STARTED',
		timestamp: minutesAgo(14),
		executionId: 'exec-7f31c2a9',
		workflowId: 'release-train',
	},
	{
		id: 'evt-run-2',
		type: 'WORKFLOW_EXECUTION_COMPLETED',
		timestamp: minutesAgo(11),
		executionId: 'exec-7f31c2a9',
		workflowId: 'release-train',
	},
];
