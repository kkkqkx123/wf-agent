import { request } from '#lib/api/client';
import { openGetStream } from '#lib/api/stream';

/** One node of a conversation tree, without its message bodies. */
export interface TreeReplyView {
	state: 'pending' | 'kept' | 'discarded' | 'interrupted' | 'failed' | string;
	message_id: string;
	based_on_version: number;
	origin: 'model' | 'human' | string;
	acknowledged: boolean;
	model_drift: boolean;
	edited_at?: number;
	superseded: string[];
}

export interface TreeNodeView {
	id: string;
	parent: string;
	ordinal: number;
	kind: 'turn' | 'premise';
	user_message_id: string;
	label?: string;
	reply?: TreeReplyView;
	deleted: boolean;
	dirty: boolean;
	base_version: number;
	created_at: number;
	updated_at: number;
}

export interface TreePoolView {
	graft_id: string;
	label?: string;
	node_count: number;
	detached_at: number;
}

export interface TreeInflightView {
	turn_id: string;
	node_id: string;
	text: string;
	reasoning: string;
}

/** One node whose stored reply no longer matches its inputs. */
export interface TreeDirtyEntry {
	node_id: string;
	index: number;
}

export interface TreeDirtyList {
	entries: TreeDirtyEntry[];
	other_branches?: number;
}

export interface TreeSnapshot {
	session_id: string;
	tree_id: string;
	version: number;
	profile_id?: string;
	active_leaf?: string;
	inflight?: TreeInflightView;
	dirty: TreeDirtyList;
	nodes: TreeNodeView[];
	pool: TreePoolView[];
	/** Path messages dropped by the last per-request budget narrowing. */
	last_path_dropped?: number;
}

/** One projected message of the path ending at a leaf. */
export interface TreePathEntry {
	node_id: string;
	message: {
		id: string;
		role: string;
		content: unknown;
		timestamp?: number;
	};
	role: 'context' | 'user' | 'tool_trace' | 'reply' | string;
	retained: boolean;
	dirty: boolean;
}

export interface TreeTurnHandle {
	turn_id: string;
	node_id: string;
	parent: string;
	version: number;
}

export interface TreeStepHandle {
	job_id: string;
	leaf?: string;
	plan: string[];
}

export interface TreeNodeChange {
	version: number;
	dirty: number;
	restale: string[];
}

/** Wire envelope used by every tree endpoint. */
interface TreeEnvelope<T> {
	success: boolean;
	data?: T;
	error?: { message?: string };
}

async function treeRequest<T>(
	method: 'GET' | 'POST' | 'DELETE',
	path: string,
	body?: unknown,
	directory?: string,
): Promise<T> {
	const res = await request(method, path, { body, directory });
	const envelope = (res.data ?? res.error) as TreeEnvelope<T> | null;
	if (res.error || !envelope?.success || envelope.data === undefined) {
		throw new Error(envelope?.error?.message ?? `Tree request failed (HTTP ${res.status})`);
	}
	return envelope.data;
}

function sessionPath(sessionId: string, suffix = ''): string {
	return `/api/v1/chat/sessions/${encodeURIComponent(sessionId)}${suffix}`;
}

function nodePath(sessionId: string, nodeId: string, suffix = ''): string {
	return sessionPath(sessionId, `/nodes/${encodeURIComponent(nodeId)}${suffix}`);
}

/** Create an empty tree session pinned to the tree shape. */
export function createTreeSession(
	body: {
		profileId?: string;
		allowedTools?: string;
	},
	directory?: string,
): Promise<{ session_id: string; tree_id: string; version: number }> {
	return treeRequest(
		'POST',
		'/api/v1/chat/sessions',
		{
			...(body.profileId ? { profile_id: body.profileId } : {}),
			...(body.allowedTools && body.allowedTools.length > 0
				? { allowed_tools: body.allowedTools }
				: {}),
		},
		directory,
	);
}

export function fetchTreeSnapshot(
	sessionId: string,
	leaf?: string,
	directory?: string,
): Promise<TreeSnapshot> {
	const query = leaf ? `?leaf=${encodeURIComponent(leaf)}` : '';
	return treeRequest('GET', sessionPath(sessionId, query), undefined, directory);
}

export function fetchTreePath(
	sessionId: string,
	leaf?: string,
	directory?: string,
): Promise<TreePathEntry[]> {
	const query = leaf ? `?leaf=${encodeURIComponent(leaf)}` : '';
	return treeRequest('GET', sessionPath(sessionId, `/path${query}`), undefined, directory);
}

export function fetchTreeDirty(
	sessionId: string,
	leaf?: string,
	directory?: string,
): Promise<TreeDirtyList> {
	const query = leaf ? `?leaf=${encodeURIComponent(leaf)}` : '';
	return treeRequest('GET', sessionPath(sessionId, `/dirty${query}`), undefined, directory);
}

export function listTreeGrafts(sessionId: string, directory?: string): Promise<TreePoolView[]> {
	return treeRequest('GET', sessionPath(sessionId, '/grafts'), undefined, directory);
}

/** Submit one turn; the session stream carries the answer. */
export function submitTreeTurn(
	sessionId: string,
	body: {
		profileId: string;
		message: string;
		parent?: string;
		images?: unknown[];
		allowedTools?: string[];
		ifVersion?: number;
	},
	directory?: string,
): Promise<TreeTurnHandle> {
	return treeRequest(
		'POST',
		sessionPath(sessionId, '/turns'),
		{
			profile_id: body.profileId,
			message: body.message,
			...(body.parent ? { parent: body.parent } : {}),
			...(body.images && body.images.length > 0 ? { images: body.images } : {}),
			...(body.allowedTools && body.allowedTools.length > 0
				? { allowed_tools: body.allowedTools }
				: {}),
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function cancelTreeTurn(
	sessionId: string,
	turnId: string,
	directory?: string,
): Promise<boolean> {
	return treeRequest<{ cancelled: boolean }>(
		'POST',
		sessionPath(sessionId, `/turns/${encodeURIComponent(turnId)}/cancel`),
		undefined,
		directory,
	).then((result) => result.cancelled);
}

export function stepTreeSession(
	sessionId: string,
	body: {
		mode?: 'single' | 'forward';
		leaf?: string;
		nodeId?: string;
		profileId?: string;
		ifVersion?: number;
		policy?: string;
	},
	directory?: string,
): Promise<TreeStepHandle> {
	return treeRequest(
		'POST',
		sessionPath(sessionId, '/step'),
		{
			mode: body.mode ?? 'single',
			...(body.leaf ? { leaf: body.leaf } : {}),
			...(body.nodeId ? { node_id: body.nodeId } : {}),
			...(body.profileId ? { profile_id: body.profileId } : {}),
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
			...(body.policy ? { policy: body.policy } : {}),
		},
		directory,
	);
}

export function cancelTreeStep(
	sessionId: string,
	jobId: string,
	directory?: string,
): Promise<boolean> {
	return treeRequest<{ cancelled: boolean }>(
		'POST',
		sessionPath(sessionId, `/step/${encodeURIComponent(jobId)}/cancel`),
		undefined,
		directory,
	).then((result) => result.cancelled);
}

export function setTreeLeaf(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<number> {
	return treeRequest<{ version: number }>(
		'POST',
		sessionPath(sessionId, '/leaf'),
		{
			node_id: nodeId,
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	).then((result) => result.version);
}

export function detachTreeSubtree(
	sessionId: string,
	body: { nodeId: string; carryPrefix?: boolean; label?: string; ifVersion?: number },
	directory?: string,
): Promise<{ graft_id: string; nodes: number; version: number }> {
	return treeRequest(
		'POST',
		sessionPath(sessionId, '/detach'),
		{
			node_id: body.nodeId,
			...(body.carryPrefix === undefined ? {} : { carry_prefix: body.carryPrefix }),
			...(body.label ? { label: body.label } : {}),
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function attachTreeGraft(
	sessionId: string,
	body: {
		graftId: string;
		parent: string;
		replace?: string;
		ifVersion?: number;
	},
	directory?: string,
): Promise<{ moved: number; replaced_graft_id?: string; version: number }> {
	return treeRequest(
		'POST',
		sessionPath(sessionId, '/attach'),
		{
			graft_id: body.graftId,
			parent: body.parent,
			...(body.replace ? { replace: body.replace } : {}),
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function deleteTreeNode(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	const query = ifVersion === undefined ? '' : `?if_version=${ifVersion}`;
	return treeRequest('DELETE', nodePath(sessionId, nodeId, query), undefined, directory);
}

export function insertTreeNodeBefore(
	sessionId: string,
	nodeId: string,
	body: { text: string; premise?: boolean; label?: string; ifVersion?: number },
	directory?: string,
): Promise<{ node_id: string; version: number }> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/insert-before'),
		{
			text: body.text,
			...(body.premise === undefined ? {} : { premise: body.premise }),
			...(body.label ? { label: body.label } : {}),
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function spliceTreeNode(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/splice'),
		{
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	);
}

export function reparentTreeNode(
	sessionId: string,
	nodeId: string,
	body: { newParent: string; ifVersion?: number },
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/reparent'),
		{
			new_parent: body.newParent,
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function writeTreeNodeContent(
	sessionId: string,
	nodeId: string,
	body: { text: string; ifVersion?: number },
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/content'),
		{
			text: body.text,
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function editTreeNodeBranch(
	sessionId: string,
	nodeId: string,
	body: { text: string; ifVersion?: number },
	directory?: string,
): Promise<{ node_id: string; version: number }> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/edit'),
		{
			text: body.text,
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function writeTreeNodeReply(
	sessionId: string,
	nodeId: string,
	body: { text: string; ifVersion?: number },
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/reply'),
		{
			text: body.text,
			...(body.ifVersion === undefined ? {} : { if_version: body.ifVersion }),
		},
		directory,
	);
}

export function discardTreeNodeReply(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/reply/discard'),
		{
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	);
}

export function restoreTreeNodeReply(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/reply/restore'),
		{
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	);
}

export function acknowledgeTreeNode(
	sessionId: string,
	nodeId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		nodePath(sessionId, nodeId, '/acknowledge'),
		{
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	);
}

export function undoTreeSurgery(
	sessionId: string,
	ifVersion?: number,
	directory?: string,
): Promise<TreeNodeChange> {
	return treeRequest(
		'POST',
		sessionPath(sessionId, '/undo'),
		{
			...(ifVersion === undefined ? {} : { if_version: ifVersion }),
		},
		directory,
	);
}

export function deleteTreeSession(sessionId: string, directory?: string): Promise<boolean> {
	return treeRequest<{ deleted: boolean }>(
		'DELETE',
		sessionPath(sessionId),
		undefined,
		directory,
	).then((result) => result.deleted);
}

/** One allow-listed tool executed during a read-only tree turn. */
export interface TreeTurnTool {
	turnId: string;
	nodeId: string;
	toolName: string;
	callId: string;
	success: boolean;
	/** Model-supplied arguments of the call; absent on older server frames. */
	input?: unknown;
	/** Inline tool result payload; absent on older server frames. */
	output?: unknown;
	/** Failure text for a failed call. */
	error?: string;
	/** Wall-clock execution duration in milliseconds. */
	durationMs?: number;
	/** Whether the inline result was cut by the overflow policy. */
	truncated?: boolean;
}

/** Decode a `turn.tool` frame; malformed frames are dropped. The detail
 * fields (input, output, duration) are optional so frames from servers
 * that only carry the five base fields still decode. */
export function decodeTreeTurnTool(data: unknown): TreeTurnTool | null {
	if (typeof data !== 'object' || data === null) return null;
	const frame = data as Record<string, unknown>;
	const { turn_id, node_id, tool_name, call_id, success } = frame;
	if (
		typeof turn_id !== 'string' ||
		typeof node_id !== 'string' ||
		typeof tool_name !== 'string' ||
		typeof call_id !== 'string' ||
		typeof success !== 'boolean'
	) {
		return null;
	}
	const tool: TreeTurnTool = {
		turnId: turn_id,
		nodeId: node_id,
		toolName: tool_name,
		callId: call_id,
		success,
	};
	if (frame.input !== undefined) tool.input = frame.input;
	if (frame.output !== undefined) tool.output = frame.output;
	if (typeof frame.error === 'string') tool.error = frame.error;
	if (typeof frame.duration_ms === 'number' && Number.isFinite(frame.duration_ms)) {
		tool.durationMs = Math.max(0, frame.duration_ms);
	}
	if (frame.truncated === true) tool.truncated = true;
	return tool;
}

/** A decoded stream frame of one tree session. */
export type TreeEvent =
	| { kind: 'snapshot'; snapshot: TreeSnapshot }
	| { kind: 'turn.started'; turnId: string; nodeId: string; parent: string }
	| { kind: 'turn.delta'; turnId: string; nodeId: string; content: string }
	| { kind: 'turn.reasoning'; turnId: string; nodeId: string; content: string }
	| { kind: 'turn.usage'; turnId: string; nodeId: string }
	| { kind: 'turn.tool'; tool: TreeTurnTool }
	| { kind: 'turn.completed'; turnId: string; nodeId: string }
	| {
			kind: 'turn.failed';
			turnId: string;
			nodeId: string;
			error: string;
			/** Server-side end reason: `cancelled` keeps a stopped turn apart
			 * from a real failure. Older servers omit it and count as failed. */
			reason: string;
	  }
	| { kind: 'turn.cancelled'; turnId: string; nodeId: string }
	| { kind: 'tree.changed'; version: number; change: string; nodeId?: string }
	| {
			kind: 'dirty.changed';
			version: number;
			/** Full stale list of the tree; null when the frame omits it. */
			entries: TreeDirtyEntry[] | null;
			otherBranches: number;
	  }
	| { kind: 'step.started'; jobId: string; mode: string; plan: string[] }
	| { kind: 'step.progress'; jobId: string; done: number; total: number; nodeId?: string }
	| { kind: 'step.completed'; jobId: string; reason: string }
	| { kind: 'workspace.conflict'; path: string; notice: string }
	| { kind: 'workspace.lock'; action: string; resources: string[] }
	| {
			kind: 'error';
			message: string;
			/** Server wait hint from a rejected handshake (`Retry-After`),
			 * in milliseconds; null when the failure carried no hint. */
			retryAfterMs: number | null;
	  };

function text(value: unknown): string {
	return typeof value === 'string' ? value : '';
}

/** Narrow one wire entry of a stale list; malformed entries are dropped. */
function isDirtyEntry(value: unknown): value is TreeDirtyEntry {
	if (typeof value !== 'object' || value === null) return false;
	const frame = value as Record<string, unknown>;
	return typeof frame.node_id === 'string' && typeof frame.index === 'number';
}

/** Decode a raw SSE frame into the typed tree event the controller consumes. */
export function decodeTreeEvent(event: string, raw: unknown): TreeEvent | null {
	const data = typeof raw === 'object' && raw !== null ? (raw as Record<string, unknown>) : null;
	switch (event) {
		case 'session.snapshot':
			return data && Array.isArray(data.nodes)
				? { kind: 'snapshot', snapshot: data as unknown as TreeSnapshot }
				: null;
		case 'turn.started':
			return data && text(data.turn_id) && text(data.node_id)
				? {
						kind: 'turn.started',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
						parent: text(data.parent),
					}
				: null;
		case 'turn.delta':
			return data && text(data.turn_id)
				? {
						kind: 'turn.delta',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
						content: text(data.content),
					}
				: null;
		case 'turn.reasoning':
			return data && text(data.turn_id)
				? {
						kind: 'turn.reasoning',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
						content: text(data.content),
					}
				: null;
		case 'turn.usage':
			return data && text(data.turn_id)
				? {
						kind: 'turn.usage',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
					}
				: null;
		case 'turn.tool': {
			const tool = decodeTreeTurnTool(raw);
			return tool ? { kind: 'turn.tool', tool } : null;
		}
		case 'turn.completed':
			return data && text(data.turn_id)
				? {
						kind: 'turn.completed',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
					}
				: null;
		case 'turn.failed':
			return data && text(data.turn_id)
				? {
						kind: 'turn.failed',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
						error: text(data.error),
						reason: text(data.reason),
					}
				: null;
		case 'turn.cancelled':
			return data && text(data.turn_id)
				? {
						kind: 'turn.cancelled',
						turnId: text(data.turn_id),
						nodeId: text(data.node_id),
					}
				: null;
		case 'tree.changed':
			return data && typeof data.version === 'number'
				? {
						kind: 'tree.changed',
						version: data.version,
						change: text(data.change),
						...(text(data.node_id) ? { nodeId: text(data.node_id) } : {}),
					}
				: null;
		case 'dirty.changed':
			// The frame carries the full stale list of the tree, so a client can
			// repaint the badges without re-reading the snapshot.
			return data && typeof data.version === 'number'
				? {
						kind: 'dirty.changed',
						version: data.version,
						entries: Array.isArray(data.nodes) ? data.nodes.filter(isDirtyEntry) : null,
						otherBranches: typeof data.other_branches === 'number' ? data.other_branches : 0,
					}
				: null;
		case 'step.started':
			return data && text(data.job_id)
				? {
						kind: 'step.started',
						jobId: text(data.job_id),
						mode: text(data.mode),
						plan: Array.isArray(data.plan)
							? data.plan.filter((item): item is string => typeof item === 'string')
							: [],
					}
				: null;
		case 'step.progress':
			return data && text(data.job_id)
				? {
						kind: 'step.progress',
						jobId: text(data.job_id),
						done: typeof data.done === 'number' ? data.done : 0,
						total: typeof data.total === 'number' ? data.total : 0,
						...(text(data.node_id) ? { nodeId: text(data.node_id) } : {}),
					}
				: null;
		case 'workspace.conflict': {
			const conflict =
				data && typeof data.conflict === 'object' && data.conflict !== null
					? (data.conflict as Record<string, unknown>)
					: null;
			const path = text(data?.path) || text(conflict?.path);
			if (!path) return null;
			const other =
				text(conflict?.other_session_title) ||
				text(conflict?.other_session_id) ||
				(conflict?.external === true ? 'external editor' : 'another session');
			const kind = text(conflict?.kind);
			return {
				kind: 'workspace.conflict',
				path,
				notice: kind
					? `Workspace notice: '${path}' modified by ${other} (${kind})`
					: `Workspace notice: '${path}' modified by ${other}`,
			};
		}
		case 'workspace.lock': {
			if (!data) return null;
			const action = text(data.action);
			if (!action) return null;
			const resources = Array.isArray(data.resources)
				? data.resources.filter((item): item is string => typeof item === 'string')
				: [];
			return { kind: 'workspace.lock', action, resources };
		}
		case 'step.completed':
		case 'step.stopped':
			return data && text(data.job_id)
				? {
						kind: 'step.completed',
						jobId: text(data.job_id),
						reason: text(data.reason),
					}
				: null;
		case 'session.error': {
			// The failure object is the local StreamFailure, not a wire frame;
			// keep its wait hint so the reconnect pacing can honor it.
			const failure = (typeof raw === 'object' && raw !== null ? raw : {}) as {
				message?: unknown;
				retryAfterMs?: unknown;
			};
			return {
				kind: 'error',
				message:
					typeof failure.message === 'string'
						? failure.message
						: 'Tree session stream failed',
				retryAfterMs:
					typeof failure.retryAfterMs === 'number' && Number.isFinite(failure.retryAfterMs)
						? failure.retryAfterMs
						: null,
			};
		}
		default:
			return null;
	}
}

/** Subscribe to one tree session. The first frame is always a snapshot. */
export function subscribeTreeSession(
	sessionId: string,
	onFrame: (event: string, data: unknown) => void,
	signal: AbortSignal,
	directory?: string,
): Promise<void> {
	return openGetStream({
		path: sessionPath(sessionId, '/stream'),
		directory,
		signal,
		onFrame,
		onError: (failure) => {
			onFrame('session.error', failure);
		},
	});
}
