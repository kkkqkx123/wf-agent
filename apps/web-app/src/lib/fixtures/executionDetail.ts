/**
 * Execution detail projections: node traces, input contexts, reasoning steps,
 * graph topology and analysis aggregates derived from the run fixtures.
 *
 * Deriving instead of hand-writing keeps the detail views consistent with the
 * list fixtures and avoids a second copy of every topology.
 */

import type { Execution, NodeExecution } from '#lib/types/models';
import { FIXTURE_EPOCH } from './clock';
import { executions, executionGraphs } from './executions';

export interface NodeTraceRow {
	execution_id: string;
	node_id: string;
	node_name: string;
	node_type: string;
	status: string;
	start_time: number;
	end_time: number | null;
	duration: number | null;
	input: unknown;
	output: unknown;
	retry_count: number;
	error: string | null;
	tool_dependencies: Array<{ tool_name: string; call_count: number }>;
	metadata: unknown;
}

export interface GraphNodeRow {
	id: string;
	name: string;
	node_type: string;
	status?: string;
}

export interface GraphEdgeRow {
	id: string;
	source_node_id: string;
	target_node_id: string;
	edge_type: string;
	condition: string | null;
}

export function findExecution(id: string): Execution {
	return executions.find((entry) => entry.id === id) ?? executions[0];
}

/**
 * Node statuses follow the same rule as the graph overview: a failed run marks
 * the fixture failures, the current node is running, and preceding nodes have
 * completed.
 */
function nodeStatus(execution: Execution, nodeId: string, index: number, order: string[]): string {
	const fixture = executionGraphs[execution.workflowId];
	if (!fixture) return 'pending';
	if (execution.status === 'queued') return 'pending';
	if (execution.status === 'failed' && fixture.failedNodes.includes(nodeId)) return 'failed';
	if (execution.currentNode === nodeId) return 'running';
	const currentIndex = execution.currentNode ? order.indexOf(execution.currentNode) : -1;
	const done = execution.status === 'completed' ? order.length : Math.max(0, currentIndex);
	return index < done ? 'completed' : 'pending';
}

export function executionGraphNodes(id: string): GraphNodeRow[] {
	const execution = findExecution(id);
	const fixture = executionGraphs[execution.workflowId];
	if (!fixture) return [];
	const order = fixture.graph.nodes.map((node) => node.id);
	return fixture.graph.nodes.map((node, index) => ({
		id: node.id,
		name: node.label,
		node_type: node.kind,
		status: nodeStatus(execution, node.id, index, order),
	}));
}

export function executionGraphEdges(id: string): GraphEdgeRow[] {
	const execution = findExecution(id);
	const fixture = executionGraphs[execution.workflowId];
	if (!fixture) return [];
	return fixture.graph.edges.map((edge) => ({
		id: edge.id,
		source_node_id: edge.from,
		target_node_id: edge.to,
		edge_type: 'DEFAULT',
		condition: edge.label ?? null,
	}));
}

export function executionGraph(id: string): { nodes: GraphNodeRow[]; edges: GraphEdgeRow[] } {
	return { nodes: executionGraphNodes(id), edges: executionGraphEdges(id) };
}

export function executionNeighbors(
	id: string,
	nodeId: string,
): { predecessors: string[]; successors: string[] } {
	const edges = executionGraphEdges(id);
	return {
		predecessors: edges
			.filter((edge) => edge.target_node_id === nodeId)
			.map((edge) => edge.source_node_id),
		successors: edges
			.filter((edge) => edge.source_node_id === nodeId)
			.map((edge) => edge.target_node_id),
	};
}

export function executionPathStats(id: string): Array<{
	node_count: number;
	edge_count: number;
	nodes: string[];
}> {
	const nodes = executionGraphNodes(id).map((node) => node.id);
	return [{ node_count: nodes.length, edge_count: Math.max(0, nodes.length - 1), nodes }];
}

export function executionNodeTraces(id: string): NodeTraceRow[] {
	const execution = findExecution(id);
	return executionGraphNodes(id).map((node, index) => {
		const offset = (index + 1) * 60_000;
		const running = node.status === 'running';
		const failed = node.status === 'failed';
		return {
			execution_id: execution.id,
			node_id: node.id,
			node_name: node.name,
			node_type: node.node_type,
			status: node.status ?? 'pending',
			start_time: FIXTURE_EPOCH - offset,
			end_time: running ? null : FIXTURE_EPOCH - offset + 45_000,
			duration: running ? null : 45_000,
			input: { node: node.id },
			output: failed ? null : { accepted: true, node: node.id },
			retry_count: failed ? 1 : 0,
			error: failed ? 'sandbox exited with status 1' : null,
			tool_dependencies: [{ tool_name: 'shell.exec', call_count: index % 2 === 0 ? 1 : 2 }],
			metadata: { preview: true },
		};
	});
}

export function executionInputContext(id: string, nodeId: string): Record<string, unknown> {
	const node = executionGraphNodes(id).find((entry) => entry.id === nodeId);
	return {
		node_id: nodeId,
		node_name: node?.name ?? nodeId,
		node_type: node?.node_type ?? 'STEP',
		input_parameters: { node: nodeId },
		available_variables: [
			{ name: 'releaseChannel', value: 'staging', type: 'string', source: 'workflow input' },
			{ name: 'candidate', value: '4.2.0-rc3', type: 'string', source: 'upstream node' },
		],
		timestamp: FIXTURE_EPOCH,
	};
}

export function executionReasoningSteps(nodeId: string): Array<Record<string, unknown>> {
	return [
		{
			step_id: `${nodeId}-r1`,
			reasoning_type: 'analysis',
			content: `Inspect inputs for node ${nodeId} before acting.`,
			confidence: 0.82,
			conclusions: ['inputs are complete'],
		},
		{
			step_id: `${nodeId}-r2`,
			reasoning_type: 'decision',
			content: 'Choose the default branch because the guard passed.',
			confidence: 0.74,
			conclusions: ['take default edge'],
		},
	];
}

export interface ExecutionAnalysis {
	slow_nodes: Array<{ node_id: string; duration_ms: number; success: boolean }>;
	decision_points: string[];
	failed_nodes: string[];
	critical_path: { nodes: string[]; length: number };
	efficiency: {
		executed_steps: number;
		optimal_steps: number;
		efficiency_ratio: number;
		wasteful_nodes: number;
		retry_count: number;
	};
}

export function executionAnalysis(id: string): ExecutionAnalysis {
	const execution = findExecution(id);
	const fixture = executionGraphs[execution.workflowId];
	const nodes = executionGraphNodes(id);
	const failed = execution.status === 'failed' ? (fixture?.failedNodes ?? []) : [];
	const critical = fixture?.criticalPath ?? nodes.map((node) => node.id);
	const executed = nodes.filter((node) => node.status !== 'pending').length;
	return {
		slow_nodes: nodes.slice(0, 3).map((node, index) => ({
			node_id: node.id,
			duration_ms: 45_000 + index * 12_000,
			success: node.status !== 'failed',
		})),
		decision_points: nodes.filter((node) => node.node_type === 'decision').map((node) => node.id),
		failed_nodes: failed,
		critical_path: { nodes: critical, length: critical.length },
		efficiency: {
			executed_steps: executed,
			optimal_steps: Math.max(1, nodes.length),
			efficiency_ratio: nodes.length === 0 ? 1 : Math.min(1, executed / nodes.length),
			wasteful_nodes: nodes.filter((node) => node.status === 'pending').length,
			retry_count: failed.length,
		},
	};
}

/** Node executions for the state tab, projected from the same traces. */
export function executionNodeRows(id: string): NodeExecution[] {
	return executionNodeTraces(id).map((row) => ({
		nodeId: row.node_id,
		nodeType: row.node_type,
		nodeName: row.node_name,
		startedAt: new Date(row.start_time).toISOString(),
		endedAt: row.end_time === null ? null : new Date(row.end_time).toISOString(),
		durationMs: row.duration ?? 0,
		error: row.error,
		input: row.input,
		result: row.output,
		metadata: row.metadata,
	}));
}
