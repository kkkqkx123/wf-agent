import type { Execution, Metric } from '#lib/types/models';
import { listCheckpoints } from '#lib/services/checkpoints';
import { countUnifiedExecutions, listUnifiedExecutions } from '#lib/services/executions';
import { getTriggerExecutionStats } from '#lib/services/triggers';
import { listWorkflows } from '#lib/services/workflows';

/** Aggregated overview metrics, mirroring the TUI DashboardData. */
export interface DashboardStats {
	workflowCount: number;
	executionCount: number;
	runningCount: number;
	checkpointCount: number;
	/** Trigger fires recorded across every execution. */
	triggerFires: number;
	/** Fires that failed or never ran because the listener stopped. */
	triggerFailures: number;
	recentExecutions: Execution[];
	metrics: Metric[];
}

/**
 * Fetch the overview numbers. The execution count is the server-side total;
 * workflow and checkpoint counts still reflect the first page because those
 * list contracts expose no count endpoint yet. Trigger fires are folded in
 * here rather than on a dedicated page, since their outcome distribution is
 * just another cut of execution results.
 */
export async function loadDashboardStats(): Promise<DashboardStats> {
	const [workflows, executions, checkpoints, executionTotal, triggerStats] = await Promise.all([
		listWorkflows({ limit: 200 }),
		listUnifiedExecutions({ limit: 200 }),
		listCheckpoints({ limit: 200 }).catch(() => null),
		countUnifiedExecutions().catch(() => null),
		getTriggerExecutionStats().catch(() => null),
	]);

	const runningCount = executions.items.filter((e) => e.status === 'running').length;
	const workflowCount = workflows.items.length;
	const executionCount = executionTotal ?? executions.items.length;
	const checkpointCount = checkpoints?.items.length ?? 0;
	const recentExecutions = executions.items.slice(0, 8);
	const triggerFires = triggerStats
		? Object.values(triggerStats).reduce((sum, count) => sum + count, 0)
		: 0;
	const triggerFailures = (triggerStats?.failed ?? 0) + (triggerStats?.abandoned ?? 0);

	// Labels ship as translation keys; the grid renders them so this service
	// stays locale-agnostic.
	const metrics: Metric[] = [
		{ label: '', labelKey: 'page.dashboard.metricWorkflows', value: String(workflowCount) },
		{ label: '', labelKey: 'page.dashboard.metricExecutions', value: String(executionCount) },
		{
			label: '',
			labelKey: 'common.status.running',
			value: String(runningCount),
			tone: runningCount > 0 ? 'running' : 'neutral',
		},
		{ label: '', labelKey: 'page.dashboard.metricCheckpoints', value: String(checkpointCount) },
		{ label: '', labelKey: 'page.dashboard.metricTriggerFires', value: String(triggerFires) },
		{
			label: '',
			labelKey: 'page.dashboard.metricTriggerFailures',
			value: String(triggerFailures),
			tone: triggerFailures > 0 ? 'danger' : 'neutral',
		},
	];

	return {
		workflowCount,
		executionCount,
		runningCount,
		checkpointCount,
		triggerFires,
		triggerFailures,
		recentExecutions,
		metrics,
	};
}
