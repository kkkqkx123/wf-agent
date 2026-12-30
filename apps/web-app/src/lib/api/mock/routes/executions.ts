/** Mock routes: unified executions, audit views and artifacts. */

import { agentLoops, loopMessages } from '#lib/fixtures/agentLoops';
import {
	executionGraphs,
	executions,
	executionHierarchy,
	executionHistory,
	executionSubtree,
	executionToolCalls,
} from '#lib/fixtures/executions';
import {
	executionAnalysis,
	executionGraph,
	executionGraphEdges,
	executionGraphNodes,
	executionInputContext,
	executionNeighbors,
	executionNodeTraces,
	executionPathStats,
	executionReasoningSteps,
} from '#lib/fixtures/executionDetail';
import { executionTimeline } from '#lib/fixtures/executions';
import { camelToSnakeDeep, cursorPageView, rawTextBody, type MockRouter } from '../router';

interface LifecycleState {
	state: 'active' | 'preserved' | 'archived';
	archived_at_ms?: number;
	preserved_at_ms?: number;
	updated_at_ms?: number;
}

export function registerExecutions(router: MockRouter): void {
	// Lifecycle and control actions only exist for known executions; unknown
	// ids stay unrouted so services surface the same NotFound they would see
	// against a real server.
	const lifecycles = new Map<string, LifecycleState>();
	const knownExecution = (id: string): boolean => executions.some((entry) => entry.id === id);
	const lifecycleOf = (id: string): Record<string, unknown> => {
		const current = lifecycles.get(id) ?? { state: 'active' as const };
		return {
			execution_id: id,
			state: current.state,
			archived_at_ms: current.archived_at_ms ?? null,
			preserved_at_ms: current.preserved_at_ms ?? null,
			updated_at_ms: current.updated_at_ms ?? Date.now(),
		};
	};
	const setLifecycle = (id: string, state: LifecycleState['state']): Record<string, unknown> => {
		const next: LifecycleState = {
			state,
			updated_at_ms: Date.now(),
			...(state === 'archived' ? { archived_at_ms: Date.now() } : {}),
			...(state === 'preserved' ? { preserved_at_ms: Date.now() } : {}),
		};
		lifecycles.set(id, next);
		return lifecycleOf(id);
	};

	// ---------- execution graph / node traces / analysis ----------
	router.on('GET', '/api/v1/executions/{id}/graph', (params) =>
		camelToSnakeDeep(executionGraph(params.id)),
	);
	router.on('GET', '/api/v1/executions/{id}/graph/nodes', (params) =>
		camelToSnakeDeep(executionGraphNodes(params.id)),
	);
	router.on('GET', '/api/v1/executions/{id}/graph/edges', (params) =>
		camelToSnakeDeep(executionGraphEdges(params.id)),
	);
	router.on('GET', '/api/v1/executions/{id}/graph/neighbors/{nodeId}', (params) =>
		executionNeighbors(params.id, params.nodeId),
	);
	router.on('GET', '/api/v1/executions/{id}/graph/path-stats', (params) =>
		executionPathStats(params.id),
	);
	router.on('GET', '/api/v1/executions/{id}/nodes', (params) => executionNodeTraces(params.id));
	router.on('GET', '/api/v1/executions/{id}/nodes/{nodeId}/input-context', (params) =>
		executionInputContext(params.id, params.nodeId),
	);
	router.on('GET', '/api/v1/executions/{id}/llm-reasoning-path/{nodeId}', (params) =>
		executionReasoningSteps(params.nodeId),
	);
	router.on(
		'GET',
		'/api/v1/executions/{id}/failed-nodes',
		(params) => executionAnalysis(params.id).failed_nodes,
	);
	router.on(
		'GET',
		'/api/v1/executions/{id}/analysis/slow-nodes',
		(params) => executionAnalysis(params.id).slow_nodes,
	);
	router.on('GET', '/api/v1/executions/{id}/analysis/decision-points', (params) =>
		executionAnalysis(params.id).decision_points.map((nodeId) => ({ node_id: nodeId })),
	);
	router.on(
		'GET',
		'/api/v1/executions/{id}/analysis/efficiency',
		(params) => executionAnalysis(params.id).efficiency,
	);
	router.on('GET', '/api/v1/executions/{id}/analysis/paths', (params) => ({
		critical_path: executionAnalysis(params.id).critical_path,
	}));

	// ---------- lifecycle / retention ----------
	router.on('GET', '/api/v1/executions/{id}/lifecycle', (params) =>
		knownExecution(params.id) ? lifecycleOf(params.id) : undefined,
	);
	router.on('PUT', '/api/v1/executions/{id}/favorite', (params) =>
		knownExecution(params.id) ? setLifecycle(params.id, 'preserved') : undefined,
	);
	router.on('DELETE', '/api/v1/executions/{id}/favorite', (params) =>
		knownExecution(params.id) ? true : undefined,
	);
	router.on('POST', '/api/v1/executions/{id}/favorite/refresh', (params) =>
		knownExecution(params.id) ? lifecycleOf(params.id) : undefined,
	);
	router.on('POST', '/api/v1/executions/{id}/archive', (params) =>
		knownExecution(params.id) ? setLifecycle(params.id, 'archived') : undefined,
	);
	router.on('POST', '/api/v1/executions/{id}/preserved-bundle/restore', (params, _q, body) => {
		if (!knownExecution(params.id)) return undefined;
		const options = (body ?? {}) as { replace?: unknown; dry_run?: unknown };
		return {
			execution_id: params.id,
			action: options.dry_run === true ? 'dry_run' : 'restore',
			replace: options.replace === true,
		};
	});

	// ---------- run control ----------
	// Preview keeps the fixture status untouched: the actions acknowledge the
	// request so the controls stay enabled without inventing a live engine.
	router.on('POST', '/api/v1/executions/{id}/pause', (params) =>
		knownExecution(params.id) ? { ok: true } : undefined,
	);
	router.on('POST', '/api/v1/executions/{id}/resume', (params) =>
		knownExecution(params.id) ? { ok: true } : undefined,
	);
	router.on('POST', '/api/v1/executions/{id}/cancel', (params) =>
		knownExecution(params.id) ? { ok: true } : undefined,
	);

	router.on('GET', '/api/v1/executions/{id}/audit/tool-calls', () => {
		return camelToSnakeDeep(executionToolCalls);
	});
	// Spilled tool output. The engine writes the full text to disk when it
	// truncates a call's output and serves it as text/plain; preview stands
	// in with the fixture's own output. Unknown executions and out-of-range
	// indices stay unrouted so the service's "no spill retained" path runs.
	router.on(
		'GET',
		'/api/v1/executions/{id}/iterations/{iteration}/tool-calls/{index}/spill',
		(params) => {
			if (!knownExecution(params.id)) return undefined;
			const index = Number(params.index);
			if (!Number.isInteger(index) || index < 0 || index >= executionToolCalls.length) {
				return undefined;
			}
			return rawTextBody(executionToolCalls[index].output);
		},
	);
	router.on('GET', '/api/v1/executions/{id}/audit/timeline', () => {
		return camelToSnakeDeep(executionTimeline);
	});
	const unifiedRows = (query: Record<string, unknown>) => {
		const unified = [
			...executions.map((e) => ({
				execution_id: e.id,
				execution_type: 'workflow',
				status: e.status,
				start_time: Date.parse(e.startedAt),
				end_time: e.endedAt ? Date.parse(e.endedAt) : null,
				definition_id: e.workflowId,
				version: e.version ?? null,
				parent_execution_id: null,
				error: e.error ?? null,
				session_shape: null,
			})),
			...agentLoops.map((loop) => ({
				execution_id: loop.id,
				execution_type: loop.executionType,
				status: loop.status,
				start_time: Date.parse(loop.startedAt),
				end_time: Date.parse(loop.updatedAt),
				definition_id: loop.name,
				version: null,
				parent_execution_id: null,
				error: null,
				session_shape: loop.shape ?? null,
			})),
		].sort((a, b) => b.start_time - a.start_time);
		const status = typeof query.status === 'string' ? query.status : null;
		const executionType = typeof query.execution_type === 'string' ? query.execution_type : null;
		const definitionId = typeof query.definition_id === 'string' ? query.definition_id : null;
		const sessionShape = typeof query.session_shape === 'string' ? query.session_shape : null;
		const startedFrom =
			query.started_from == null || query.started_from === '' ? null : Number(query.started_from);
		const startedTo =
			query.started_to == null || query.started_to === '' ? null : Number(query.started_to);
		return unified.filter(
			(e) =>
				(!status || e.status === status) &&
				(!executionType || e.execution_type === executionType) &&
				(!definitionId || e.definition_id === definitionId) &&
				(!sessionShape || e.session_shape === sessionShape) &&
				(startedFrom == null || e.start_time >= startedFrom) &&
				(startedTo == null || e.start_time <= startedTo),
		);
	};
	router.on('GET', '/api/v1/unified-executions', (_p, query) => {
		return cursorPageView(unifiedRows(query), +(query.limit ?? 50), query.cursor);
	});
	router.on('GET', '/api/v1/unified-executions/count', (_p, query) => {
		return { count: unifiedRows(query).length };
	});
	router.on('GET', '/api/v1/unified-executions/{id}', (params) => {
		const workflow = executions.find((e) => e.id === params.id);
		if (workflow) {
			return {
				execution_id: workflow.id,
				execution_type: 'workflow',
				status: workflow.status,
				start_time: Date.parse(workflow.startedAt),
				end_time: workflow.endedAt ? Date.parse(workflow.endedAt) : null,
				definition_id: workflow.workflowId,
				parent_execution_id: null,
				error: workflow.error ?? null,
				session_shape: null,
				record: workflow,
			};
		}
		const loop = agentLoops.find((entry) => entry.id === params.id);
		if (!loop) return undefined;
		return {
			execution_id: loop.id,
			execution_type: loop.executionType,
			status: loop.status,
			start_time: Date.parse(loop.startedAt),
			end_time: Date.parse(loop.updatedAt),
			definition_id: loop.name,
			parent_execution_id: null,
			error: null,
			session_shape: loop.shape ?? null,
			record: loop,
		};
	});
	router.on('GET', '/api/v1/executions/{id}/logs', (_p, query) => {
		const entries = executionTimeline.map((entry, index) => ({
			execution_id: null,
			workflow_id: null,
			timestamp: Date.parse(entry.at) + index,
			event_type: entry.kind,
			event_name: null,
			message: `${entry.title} — ${entry.detail}`,
		}));
		return cursorPageView(entries, +(query.limit ?? 50), query.cursor);
	});
	router.on('GET', '/api/v1/executions/{id}/artifacts', (_p, query) => {
		const entries = [
			{
				execution_id: 'preview',
				execution_type: 'workflow',
				name: 'output',
				kind: 'workflow_output',
				preview: '{"preview": true}',
				truncated: false,
				size_bytes: 18,
			},
		];
		return cursorPageView(entries, +(query.limit ?? 50), query.cursor);
	});
	router.on('GET', '/api/v1/executions/{id}/hierarchy', () => {
		return camelToSnakeDeep(executionHierarchy);
	});
	router.on('GET', '/api/v1/executions/{id}/subtree', () => {
		return camelToSnakeDeep({ ...executionSubtree, rejected: [] });
	});
	router.on('GET', '/api/v1/executions/{id}/history', () => {
		const variables: Record<string, unknown> = {};
		for (const entry of executionHistory.variables) variables[entry.key] = entry.value;
		return camelToSnakeDeep({ ...executionHistory, variables });
	});
	router.on('GET', '/api/v1/executions/{id}/graph/overview', (params) => {
		const execution = executions.find((entry) => entry.id === params.id);
		const fixture = execution ? executionGraphs[execution.workflowId] : undefined;
		if (!execution || !fixture) {
			return { graph: { nodes: [], edges: [] }, failed_nodes: [], critical_path: [] };
		}
		const failed = execution.status === 'failed' ? fixture.failedNodes : [];
		const order = fixture.graph.nodes.map((node) => node.id);
		const currentIndex = execution.currentNode ? order.indexOf(execution.currentNode) : -1;
		const done = execution.status === 'completed' ? order.length : Math.max(0, currentIndex);
		const nodes = fixture.graph.nodes.map((node, index) => {
			if (execution.status === 'queued') return { ...node, status: 'pending' };
			if (failed.includes(node.id)) return { ...node, status: 'failed' };
			if (node.id === execution.currentNode) return { ...node, status: 'running' };
			return { ...node, status: index < done ? 'completed' : 'pending' };
		});
		return {
			graph: { nodes, edges: fixture.graph.edges },
			failed_nodes: failed,
			critical_path: fixture.criticalPath,
		};
	});
	// Preview-only buffer for externally submitted variable injections.
	// Unknown executions read as unrouted (404), mirroring the backend;
	// validation parity (names, sources, policies) lives server-side only.
	let injectionSeq = 0;
	const injectionStore = new Map<
		string,
		Array<{
			injection_id: string;
			variable_name: string;
			value: unknown;
			source: string;
			submitted_at: number;
			policy: string;
		}>
	>();
	router.on('POST', '/api/v1/executions/{id}/variable-injections', (params, _q, body) => {
		if (!knownExecution(params.id)) return undefined;
		const record = {
			injection_id: `inj-preview-${(injectionSeq += 1)}`,
			variable_name: String(body?.variable_name ?? ''),
			value: body?.value ?? null,
			source: typeof body?.source === 'string' && body.source !== '' ? body.source : 'api',
			submitted_at: Date.now(),
			policy:
				typeof body?.policy === 'string' && body.policy !== '' ? body.policy : 'next_boundary',
		};
		const buffered = injectionStore.get(params.id) ?? [];
		buffered.push(record);
		injectionStore.set(params.id, buffered);
		return record;
	});
	router.on('GET', '/api/v1/executions/{id}/variable-injections', (params) => {
		if (!knownExecution(params.id)) return undefined;
		const buffered = [...(injectionStore.get(params.id) ?? [])].sort(
			(a, b) => a.submitted_at - b.submitted_at || (a.injection_id < b.injection_id ? -1 : 1),
		);
		return { injections: buffered };
	});
	router.on('DELETE', '/api/v1/executions/{id}/variable-injections/{injection_id}', (params) => {
		if (!knownExecution(params.id)) return undefined;
		const buffered = injectionStore.get(params.id) ?? [];
		const index = buffered.findIndex((entry) => entry.injection_id === params.injection_id);
		if (index === -1) return undefined;
		buffered.splice(index, 1);
		return { removed: true };
	});
}

/** Execution folding-anchor mocks: route-local store, summary required. */
interface ExecPreviewAnchor {
	id: string;
	summary: string;
	author: string;
	created_at: number;
	startId: string | null;
	endId: string | null;
}

export function registerExecutionAnchors(router: MockRouter): void {
	const store = new Map<string, Array<ExecPreviewAnchor>>();
	const knownExecution = (id: string): boolean => executions.some((entry) => entry.id === id);
	router.on('GET', '/api/v1/executions/{id}/anchors', (params) => {
		if (!knownExecution(params.id)) return undefined;
		return (store.get(params.id) ?? []).map((entry) => ({
			anchor: {
				id: entry.id,
				position: { kind: 'seqRange', start_seq: 0, end_seq: 0 },
				summary: entry.summary,
				author: entry.author,
				created_at: entry.created_at,
			},
			start_message_id: entry.startId,
			end_message_id: entry.endId,
		}));
	});

	router.on('POST', '/api/v1/executions/{id}/anchors', (params, _q, body) => {
		if (!knownExecution(params.id)) return undefined;
		const b = (body ?? {}) as Record<string, unknown>;
		const summary = typeof b.summary === 'string' ? b.summary.trim() : '';
		if (!summary) return undefined;
		const endId = typeof b.end_message_id === 'string' ? b.end_message_id : null;
		if (endId === null && typeof b.end_seq !== 'number') return undefined;
		const entry: ExecPreviewAnchor = {
			id: `exec-anchor-preview-${Date.now()}`,
			summary,
			author: typeof b.author === 'string' && b.author ? b.author : 'preview',
			created_at: Date.now(),
			startId: typeof b.start_message_id === 'string' ? b.start_message_id : null,
			endId,
		};
		const list = store.get(params.id) ?? [];
		list.push(entry);
		store.set(params.id, list);
		return {
			id: entry.id,
			position: { kind: 'seqRange', start_seq: 0, end_seq: 0 },
			summary: entry.summary,
			author: entry.author,
			created_at: entry.created_at,
		};
	});

	router.on('DELETE', '/api/v1/executions/{id}/anchors/{anchor_id}', (params) => {
		if (!knownExecution(params.id)) return undefined;
		const list = store.get(params.id) ?? [];
		const kept = list.filter((anchor) => anchor.id !== params.anchor_id);
		store.set(params.id, kept);
		return { deleted: kept.length !== list.length };
	});
}

/** Execution array browser mocks: one preview array per known execution. */
export function registerExecutionArrays(router: MockRouter): void {
	const knownExecution = (id: string): boolean => executions.some((entry) => entry.id === id);
	router.on('GET', '/api/v1/executions/{id}/arrays', (params) => {
		if (!knownExecution(params.id)) return undefined;
		return [{ context_id: 'current', message_count: loopMessages.length, anchor_count: 0 }];
	});

	router.on('GET', '/api/v1/executions/{id}/arrays/{context_id}/messages', (params) => {
		if (!knownExecution(params.id)) return undefined;
		if (params.context_id !== 'current') return undefined;
		return loopMessages.map((message) => ({
			id: message.id,
			role: message.role,
			content: message.content,
			timestamp: Date.parse(message.createdAt),
		}));
	});
}
