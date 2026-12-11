/**
 * Fixture-backed SSE for preview.
 *
 * `#lib/api/stream` uses `fetch` (EventSource only supports GET), so the mock
 * router cannot answer streaming reads. Preview installs a narrow fetch
 * interceptor: only `/api/v1/...` stream paths are served from fixtures, every
 * other request keeps the real fetch.
 */

import { createPreviewChatSession } from '#lib/fixtures/agentLoops';
import * as tree from './conversation-tree-state';

export interface MockStreamFrame {
	event: string;
	data: unknown;
}

export interface MockStreamBody {
	frames: MockStreamFrame[];
	/** Keep the response open after the last frame (session streams). */
	holdOpen: boolean;
}

function textOf(value: unknown): string {
	return typeof value === 'string' ? value : '';
}

function chunks(text: string, size = 48): string[] {
	const out: string[] = [];
	for (let index = 0; index < text.length; index += size) {
		out.push(text.slice(index, index + size));
	}
	return out.length > 0 ? out : [''];
}

function protocolFrame(type: string, data: Record<string, unknown>): MockStreamFrame {
	return { event: '', data: { type, ...data } };
}

function chatFrames(message: string): MockStreamBody {
	const answer = `Preview response: ${message || 'hello from the fixture backend'}`;
	const frames: MockStreamFrame[] = chunks(answer).map((content) =>
		protocolFrame('llm_delta', { content }),
	);
	frames.push(protocolFrame('usage', { prompt_tokens: 18, completion_tokens: 32, cost: 0 }));
	frames.push(protocolFrame('completed', { iterations: 1 }));
	return { frames, holdOpen: false };
}

/**
 * One `dirty.changed` frame carrying the full stale list, matching the
 * backend payload so the client can repaint badges without a snapshot read.
 */
function dirtyFrames(sessionId: string, fallbackVersion: number): MockStreamFrame[] {
	const payload = tree.dirtyPayloadFor(sessionId);
	if (!payload) return [{ event: 'dirty.changed', data: { version: fallbackVersion } }];
	return [{ event: 'dirty.changed', data: payload }];
}

function treeStreamFrames(sessionId: string): MockStreamBody | null {
	const snapshot = tree.snapshotFor(sessionId);
	if (!snapshot) return null;
	const frames: MockStreamFrame[] = [{ event: 'session.snapshot', data: snapshot }];

	const pending = tree.pendingTurnFor(sessionId);
	if (pending) {
		const parent = snapshot.nodes.find((node) => node.id === pending.nodeId)?.parent ?? 'root';
		frames.push({
			event: 'turn.started',
			data: { turn_id: pending.turnId, node_id: pending.nodeId, parent },
		});
		if (pending.fail) {
			// A dying turn reaches the UI exactly like a real backend failure:
			// started, then failed, with no delta in between.
			tree.failTurn(sessionId, pending.turnId);
			const updated = tree.snapshotFor(sessionId);
			frames.push({
				event: 'turn.failed',
				data: {
					turn_id: pending.turnId,
					node_id: pending.nodeId,
					error: 'Preview turn failed on purpose (fixture injection).',
				},
			});
			frames.push({
				event: 'tree.changed',
				data: {
					version: updated?.version ?? snapshot.version + 1,
					change: 'turn.failed',
					node_id: pending.nodeId,
				},
			});
			return { frames, holdOpen: true };
		}
		const answer = tree.previewAnswerFor(pending);
		for (const content of chunks(answer)) {
			frames.push({
				event: 'turn.delta',
				data: { turn_id: pending.turnId, node_id: pending.nodeId, content },
			});
		}
		frames.push({
			event: 'turn.usage',
			data: { turn_id: pending.turnId, node_id: pending.nodeId },
		});
		tree.finishTurn(sessionId, pending.turnId, answer);
		const updated = tree.snapshotFor(sessionId);
		frames.push({
			event: 'turn.completed',
			data: { turn_id: pending.turnId, node_id: pending.nodeId },
		});
		frames.push({
			event: 'tree.changed',
			data: {
				version: updated?.version ?? snapshot.version + 1,
				change: 'turn.completed',
				node_id: pending.nodeId,
			},
		});
		frames.push(...dirtyFrames(sessionId, updated?.version ?? snapshot.version + 1));
	}

	const step = tree.pendingStepFor(sessionId);
	if (step) {
		frames.push({
			event: 'step.started',
			data: { job_id: step.jobId, mode: step.mode, plan: step.plan },
		});
		step.plan.forEach((nodeId, index) => {
			frames.push({
				event: 'step.progress',
				data: {
					job_id: step.jobId,
					done: index + 1,
					total: step.plan.length,
					node_id: nodeId,
				},
			});
		});
		tree.finishStep(sessionId);
		const updated = tree.snapshotFor(sessionId);
		frames.push({
			event: 'step.completed',
			data: { job_id: step.jobId, reason: 'converged' },
		});
		frames.push(...dirtyFrames(sessionId, updated?.version ?? snapshot.version + 1));
	}

	return { frames, holdOpen: true };
}

/**
 * Resolve the fixture frames for one streaming request. Returns null when the
 * path is not a supported preview stream so the real transport stays used.
 */
export function streamBodyFor(method: string, path: string, body: unknown): MockStreamBody | null {
	if (method === 'GET') {
		const treeMatch = path.match(/^\/api\/v1\/chat\/sessions\/([^/]+)\/stream$/);
		if (treeMatch) return treeStreamFrames(decodeURIComponent(treeMatch[1]));
		if (/^\/api\/v1\/executions\/[^/]+\/error-analysis\/stream$/.test(path)) {
			return { frames: [], holdOpen: false };
		}
		if (/^\/api\/v1\/agent-loops\/[^/]+\/attach$/.test(path)) {
			return { frames: [], holdOpen: false };
		}
		return null;
	}
	if (method !== 'POST') return null;
	const payload = typeof body === 'string' ? safeJson(body) : body;
	const record = payload as Record<string, unknown> | null;
	const message = textOf(record?.message);
	if (path === '/api/v1/chat/stream') {
		const sessionId = textOf(record?.session_id);
		if (sessionId) {
			createPreviewChatSession({
				id: sessionId,
				title: message.trim().split('\n', 1)[0] || 'New chat session',
				shape: 'linear',
				profileId: textOf(record?.profile_id) || null,
			});
		}
		return chatFrames(message);
	}
	if (/^\/api\/v1\/agent-loops\/[^/]+\/stream$/.test(path)) return chatFrames(message);
	if (/^\/api\/v1\/workflows\/[^/]+\/execute\/stream$/.test(path)) {
		return {
			frames: [
				protocolFrame('llm_delta', { content: 'Preview workflow execution completed.' }),
				protocolFrame('completed', { iterations: 1 }),
			],
			holdOpen: false,
		};
	}
	return null;
}

function safeJson(value: string): unknown {
	try {
		return JSON.parse(value);
	} catch {
		return null;
	}
}

function encodeFrame(frame: MockStreamFrame): string {
	const data = JSON.stringify(frame.data);
	return frame.event ? `event: ${frame.event}\ndata: ${data}\n\n` : `data: ${data}\n\n`;
}

/** Serve one resolved preview stream as a `Response`. */
export function streamResponse(body: MockStreamBody, signal?: AbortSignal | null): Response {
	const encoder = new TextEncoder();
	const stream = new ReadableStream<Uint8Array>({
		start(controller) {
			let index = 0;
			const push = () => {
				if (signal?.aborted) {
					controller.close();
					return;
				}
				if (index < body.frames.length) {
					controller.enqueue(encoder.encode(encodeFrame(body.frames[index])));
					index += 1;
					setTimeout(push, 12);
					return;
				}
				if (!body.holdOpen) controller.close();
			};
			signal?.addEventListener('abort', () => {
				try {
					controller.close();
				} catch {
					// Already closed by the reader.
				}
			});
			push();
		},
	});
	return new Response(stream, {
		status: 200,
		headers: {
			'content-type': 'text/event-stream',
			'cache-control': 'no-cache',
		},
	});
}

/** Install the fetch interceptor once; preview client calls this at startup. */
export function installMockStreamFetch(): void {
	if (typeof window === 'undefined') return;
	const original = window.fetch.bind(window);
	window.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
		const method = (
			init?.method ?? (input instanceof Request ? input.method : 'GET')
		).toUpperCase();
		const raw =
			typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
		const path = pathnameOf(raw);
		const apiPath = path.startsWith('/mock/') ? path.slice('/mock'.length) : path;
		const body = streamBodyFor(method, apiPath, init?.body);
		if (!body) return original(input, init);
		return Promise.resolve(streamResponse(body, init?.signal));
	}) as typeof window.fetch;
}

function pathnameOf(raw: string): string {
	try {
		return raw.startsWith('http')
			? new URL(raw).pathname
			: new URL(raw, 'http://preview.local').pathname;
	} catch {
		return raw.split('?')[0];
	}
}
