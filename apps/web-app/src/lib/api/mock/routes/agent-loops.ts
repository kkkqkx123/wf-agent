/** Mock routes: agent loops, their analysis and loop-scoped checkpoints. */

import {
	agentLoops,
	findAgentLoopDetail,
	removePreviewAgentLoop,
	renamePreviewAgentLoop,
} from '#lib/fixtures/agentLoops';
import type { AgentLoopDetail, LoopMessage } from '#lib/types/models';
import { checkpoints } from '#lib/fixtures/checkpoints';
import { FIXTURE_EPOCH } from '#lib/fixtures/clock';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';
import { toCheckpointWire } from '../wire';

// Preview anchor store: loop id to anchors in backend snake_case shape.
const loopAnchors = new Map<string, Array<LoopPreviewAnchor>>();

export function registerAgentLoops(router: MockRouter): void {
	// ---------- agent-loops ----------

	/** Backend SummaryDto shape the shared service maps via toLoop. */
	function loopSummary(loop: (typeof agentLoops)[number]) {
		return {
			id: loop.id,
			status: loop.status,
			execution_type: loop.executionType,
			title: loop.name,
			current_iteration: loop.iteration,
			tool_call_count: 0,
			start_time: Date.parse(loop.startedAt),
			end_time: Date.parse(loop.updatedAt),
			execution_time: null,
			profile_id: null,
			session_shape: loop.shape ?? null,
		};
	}

	/** Wire MessageDto preserving fixture images as image_url content parts. */
	function messageWire(message: LoopMessage) {
		const parts: Array<Record<string, unknown>> = [];
		if (message.content) parts.push({ type: 'text', text: message.content });
		for (const url of message.images ?? []) {
			parts.push({ type: 'image_url', image_url: { url } });
		}
		return {
			id: message.id,
			role: message.role,
			content: parts.length > 0 ? parts : message.content,
			timestamp: Date.parse(message.createdAt),
			tool_name: message.toolName ?? null,
			thinking: null,
			metadata: null,
		};
	}

	/** One fixture tool call per iteration, drawn from the loop's own tool mix. */
	function toolCallsFor(detail: AgentLoopDetail, index: number) {
		const frequency = detail.analysis.toolFrequency;
		if (frequency.length === 0) return [];
		const { tool } = frequency[index % frequency.length];
		return [
			{
				name: tool,
				arguments: { iteration: index },
				result: `Preview ${tool} output for iteration ${index}`,
				error: null,
				tool_call_id: `${detail.id}-tc-${index}`,
				duration_ms: 800 + index * 120,
				success: true,
			},
		];
	}

	router.on('GET', '/api/v1/agent-loops/summaries', (_p, query) => {
		const term = String(query.q ?? '')
			.trim()
			.toLowerCase();
		const status = String(query.status ?? '').trim();
		const filtered = agentLoops.filter((loop) => {
			if (status && loop.status !== status) return false;
			if (!term) return true;
			return [loop.id, loop.name, loop.status].join(' ').toLowerCase().includes(term);
		});
		return pageView(filtered.map(loopSummary), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/agent-loops', (_p, query) => {
		return pageView(camelToSnakeDeep(agentLoops), +(query.limit ?? 50), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/agent-loops/{id}', (params) => {
		const detail = findAgentLoopDetail(params.id);
		return detail ? camelToSnakeDeep(detail) : undefined;
	});
	router.on('GET', '/api/v1/agent-loops/{id}/summary', (params) => {
		const detail = findAgentLoopDetail(params.id);
		return detail ? loopSummary(detail) : undefined;
	});
	router.on('GET', '/api/v1/agent-loops/{id}/conversation', (params, query) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return pageView(detail.messages.map(messageWire), +(query.limit ?? 500), +(query.offset ?? 0));
	});
	router.on('GET', '/api/v1/agent-loops/{id}/variables', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return {
			items: detail.variables.map((variable) => [variable.key, variable.value]),
			has_more: false,
			limit: 200,
			offset: 0,
		};
	});
	router.on('GET', '/api/v1/agent-loops/{id}/iteration-history', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return {
			items: detail.iterations.map((iteration) => ({
				iteration: iteration.index,
				start_time: FIXTURE_EPOCH - (detail.iterations.length - iteration.index) * 60000,
				end_time:
					FIXTURE_EPOCH -
					(detail.iterations.length - iteration.index) * 60000 +
					(iteration.durationMs ?? 0),
				duration: iteration.durationMs ?? 0,
				response_content: iteration.summary,
				tool_calls: toolCallsFor(detail, iteration.index),
			})),
			has_more: false,
			limit: 200,
			offset: 0,
		};
	});
	router.on('GET', '/api/v1/agent-loops/{id}/timeline', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		const items: Array<Record<string, unknown>> = [];
		for (const iteration of detail.iterations) {
			const base = FIXTURE_EPOCH - (detail.iterations.length - iteration.index) * 60000;
			items.push({
				id: `tl-${iteration.index}-start`,
				timestamp: base,
				type: 'iteration_start',
				description: `Iteration ${iteration.index} started: ${iteration.summary}`,
				error_severity: null,
			});
			if (iteration.status === 'completed') {
				items.push({
					id: `tl-${iteration.index}-end`,
					timestamp: base + (iteration.durationMs ?? 0),
					type: 'iteration_end',
					description: `Iteration ${iteration.index} completed`,
					error_severity: null,
				});
			}
		}
		for (const checkpoint of checkpoints.filter((row) => row.executionId === params.id)) {
			items.push({
				id: `tl-${checkpoint.id}`,
				timestamp: Date.parse(checkpoint.createdAt),
				type: 'checkpoint_created',
				description: checkpoint.note,
				error_severity: null,
			});
		}
		items.sort((a, b) => (a.timestamp as number) - (b.timestamp as number));
		return {
			items,
			limit: 50,
			next_cursor: null,
			has_more: false,
		};
	});
	router.on('GET', '/api/v1/agent-loops/{id}/checkpoints/chain', (params) => {
		if (!findAgentLoopDetail(params.id)) return undefined;
		const owned = checkpoints.map(toCheckpointWire).filter((row) => row.entity_id === params.id);
		return {
			items: owned,
			has_more: false,
			limit: 200,
			offset: 0,
		};
	});
	router.on('GET', '/api/v1/agent-loops/{id}/graph', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return {
			nodes: detail.graph.nodes.map((node, index) => ({
				node_id: node.id,
				description: node.label,
				type: node.kind,
				iteration: index + 1,
			})),
			edges: detail.graph.edges.map((edge) => ({
				edge_id: edge.id,
				from_node_id: edge.from,
				to_node_id: edge.to,
				reason: edge.label ?? null,
				was_taken: true,
			})),
			error_node_ids: [],
		};
	});
	router.on('GET', '/api/v1/agent-loops/{id}/graph/nodes', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return detail.graph.nodes.map((node, index) => ({
			node_id: node.id,
			description: node.label,
			type: node.kind,
			iteration: index + 1,
		}));
	});
	router.on('GET', '/api/v1/agent-loops/{id}/graph/edges', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return detail.graph.edges.map((edge) => ({
			edge_id: edge.id,
			from_node_id: edge.from,
			to_node_id: edge.to,
			reason: edge.label ?? null,
		}));
	});
	router.on('GET', '/api/v1/agent-loops/{id}/graph/paths/steps', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		const nodes = detail.graph.nodes;
		if (nodes.length === 0) return [];
		return detail.iterations.map((iteration, index) => ({
			step_no: iteration.index,
			node_id: nodes[index % nodes.length].id,
			node_type: nodes[index % nodes.length].kind,
			description: iteration.summary,
			iteration: iteration.index,
			timestamp: FIXTURE_EPOCH,
			duration: iteration.durationMs ?? 0,
		}));
	});
	router.on('GET', '/api/v1/agent-loops/{id}/graph/tool-frequency', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		// Plain { tool: count } map, matching the backend contract the
		// shared service narrows structurally. Returned raw so tool-name
		// keys are never case-mangled.
		const counts: Record<string, number> = {};
		for (const entry of detail.analysis.toolFrequency) {
			counts[entry.tool] = entry.count;
		}
		return counts;
	});
	router.on('GET', '/api/v1/agent-executions/{id}/errors/chain', (params) => {
		const detail = findAgentLoopDetail(params.id);
		return detail ? camelToSnakeDeep(detail.analysis.errorChain) : undefined;
	});
	router.on('GET', '/api/v1/agent-executions/{id}/errors/root-cause', (params) => {
		const detail = findAgentLoopDetail(params.id);
		if (!detail) return undefined;
		return {
			root_cause_id: '',
			error: detail.analysis.rootCause ?? '',
			chain_length: detail.analysis.errorChain.length,
			suggested_action: detail.analysis.recoveryHints[0] ?? null,
		};
	});
	router.on('POST', '/api/v1/agent-loops/{id}/pause', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/resume', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/cancel', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/checkpoints', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/checkpoints/{cid}/restore', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/run', () => ({
		agent_loop_id: 'loop-preview-run',
		result: 'Preview run accepted; connect a live backend to execute.',
		iterations: 1,
	}));
	router.on('POST', '/api/v1/agent-loops/{id}/dispatch', (params) => ({
		execution_id: `exec-dispatch-${params.id}`,
		detached: true,
	}));
	router.on('POST', '/api/v1/agent-loops/{id}/fork', (params) => ({
		agent_loop_id: `loop-preview-fork-${params.id}`,
		result: 'Preview fork accepted; connect a live backend to branch.',
		iterations: 1,
	}));
	router.on('POST', '/api/v1/agent-loops/{id}/transfer', (params) => ({
		agent_loop_id: `loop-preview-transfer-${params.id}`,
		result: 'Preview transfer accepted; connect a live backend to branch.',
		iterations: 1,
	}));
	router.on('GET', '/api/v1/agent-loops/{id}/share', (params) => ({
		shared: true,
		loop: { id: params.id, status: 'running' },
	}));
	router.on('POST', '/api/v1/agent-loops/import', () => ({
		agent_loop_id: 'loop-preview-import',
		result: 'Preview import accepted; connect a live backend to execute.',
		iterations: 1,
	}));
	router.on('POST', '/api/v1/agent-loops/{id}/append', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/append-mode', () => ({ ok: true }));
	router.on('POST', '/api/v1/agent-loops/{id}/convert-pending', () => ({ ok: true }));
	router.on('PATCH', '/api/v1/agent-loops/{id}/title', (params, _q, body) => {
		const title = (body as { title?: unknown } | undefined)?.title;
		if (typeof title !== 'string' || !title) return params.id;
		renamePreviewAgentLoop(params.id, title);
		return title;
	});
	router.on('DELETE', '/api/v1/agent-loops/{id}', (params) => {
		removePreviewAgentLoop(params.id);
		return { ok: true };
	});
	router.on('GET', '/api/v1/interactions/by-execution/{executionId}', () => pageView([], 100, 0));
	router.on('POST', '/api/v1/interactions/{id}/respond', () => ({ ok: true }));

	// ---------- workflow nested agent loops ----------
	// Static preview rows in the backend snake_case shape; the shared
	// service narrows them through the same guard as live payloads.
	router.on('GET', '/api/v1/executions/{id}/agent-loops', () => [
		{
			node_id: 'planner',
			agent_loop_id: 'loop-preview-planner',
			status: 'running',
			live: true,
			steering_pending: 1,
			followup_pending: 2,
			append_mode: 'followup',
		},
		{
			node_id: 'reviewer',
			agent_loop_id: 'loop-preview-reviewer',
			status: 'paused',
			live: false,
			steering_pending: 0,
			followup_pending: 0,
			append_mode: 'steering',
		},
	]);
	router.on('POST', '/api/v1/executions/{id}/agent-loops/{node_id}/append', () => ({ ok: true }));
	router.on('POST', '/api/v1/executions/{id}/agent-loops/{node_id}/append-mode', () => ({
		ok: true,
	}));
	router.on('POST', '/api/v1/executions/{id}/agent-loops/{node_id}/convert-pending', () => ({
		ok: true,
	}));
}

interface LoopPreviewAnchor {
	id: string;
	summary: string;
	author: string;
	created_at: number;
	startSeq: number | null;
	endSeq: number | null;
	startId: string | null;
	endId: string | null;
}

/** Loop folding-anchor mocks: route-local store, summary required. */
export function registerLoopAnchors(router: MockRouter): void {
	const knownLoop = (id: string): boolean => agentLoops.some((loop) => loop.id === id);

	router.on('GET', '/api/v1/agent-loops/{id}/anchors', (params) => {
		if (!knownLoop(params.id)) return undefined;
		return (loopAnchors.get(params.id) ?? []).map((entry) => ({
			anchor: {
				id: entry.id,
				position: { kind: 'seqRange', start_seq: entry.startSeq ?? 0, end_seq: entry.endSeq ?? 0 },
				summary: entry.summary,
				author: entry.author,
				created_at: entry.created_at,
			},
			start_message_id: entry.startId,
			end_message_id: entry.endId,
		}));
	});

	router.on('POST', '/api/v1/agent-loops/{id}/anchors', (params, _q, body) => {
		if (!knownLoop(params.id)) return undefined;
		const b = (body ?? {}) as Record<string, unknown>;
		const summary = typeof b.summary === 'string' ? b.summary.trim() : '';
		if (!summary) return undefined;
		const startId = typeof b.start_message_id === 'string' ? b.start_message_id : null;
		const endId = typeof b.end_message_id === 'string' ? b.end_message_id : null;
		const startSeq = typeof b.start_seq === 'number' ? b.start_seq : null;
		const endSeq = typeof b.end_seq === 'number' ? b.end_seq : null;
		if (endId === null && endSeq === null) return undefined;
		const entry: LoopPreviewAnchor = {
			id: `loop-anchor-preview-${Date.now()}`,
			summary,
			author: typeof b.author === 'string' && b.author ? b.author : 'preview',
			created_at: Date.now(),
			startSeq,
			endSeq,
			startId,
			endId,
		};
		const list = loopAnchors.get(params.id) ?? [];
		list.push(entry);
		loopAnchors.set(params.id, list);
		return {
			id: entry.id,
			position: { kind: 'seqRange', start_seq: startSeq ?? 0, end_seq: endSeq ?? 0 },
			summary: entry.summary,
			author: entry.author,
			created_at: entry.created_at,
		};
	});

	router.on('DELETE', '/api/v1/agent-loops/{id}/anchors/{anchor_id}', (params) => {
		if (!knownLoop(params.id)) return undefined;
		const list = loopAnchors.get(params.id) ?? [];
		const kept = list.filter((anchor) => anchor.id !== params.anchor_id);
		loopAnchors.set(params.id, kept);
		return { deleted: kept.length !== list.length };
	});
}
