import type { Execution, Metric } from '#lib/types/models';
import { listCheckpoints } from '#lib/services/checkpoints';
import { countUnifiedExecutions, listUnifiedExecutions } from '#lib/services/executions';
import { listWorkflows } from '#lib/services/workflows';

/** Aggregated overview metrics, mirroring the TUI DashboardData. */
export interface DashboardStats {
	workflowCount: number;
	executionCount: number;
	runningCount: number;
	checkpointCount: number;
	recentExecutions: Execution[];
	metrics: Metric[];
}

/**
 * Fetch the overview numbers. The execution count is the server-side total;
 * workflow and checkpoint counts still reflect the first page because those
 * list contracts expose no count endpoint yet. Trigger fires have no
 * global aggregate: a fire only means something inside its own execution,
 * so they surface on the execution inspector instead of here.
 */
export async function loadDashboardStats(): Promise<DashboardStats> {
	const [workflows, executions, checkpoints, executionTotal] = await Promise.all([
		listWorkflows({ limit: 200 }),
		listUnifiedExecutions({ limit: 200 }),
		listCheckpoints({ limit: 200 }).catch(() => null),
		countUnifiedExecutions().catch(() => null),
	]);

	const runningCount = executions.items.filter((e) => e.status === 'running').length;
	const workflowCount = workflows.items.length;
	const executionCount = executionTotal ?? executions.items.length;
	const checkpointCount = checkpoints?.items.length ?? 0;
	const recentExecutions = executions.items.slice(0, 8);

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
	];

	return {
		workflowCount,
		executionCount,
		runningCount,
		checkpointCount,
		recentExecutions,
		metrics,
	};
}
