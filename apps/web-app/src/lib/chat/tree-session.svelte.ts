import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import type { ImagePayload } from '#lib/services/streaming';
import type { LoopMessage, MessageRole } from '#lib/types/models';
import { leafNodes, previewState, siblingCount, type PreviewState } from '#lib/chat/branch-nav';
import { reconnectDelay } from '#lib/chat/stream-backoff';
import {
	acknowledgeTreeNode,
	attachTreeGraft,
	cancelTreeStep,
	cancelTreeTurn,
	decodeTreeEvent,
	deleteTreeNode,
	deleteTreeSession,
	detachTreeSubtree,
	discardTreeNodeReply,
	editTreeNodeBranch,
	fetchTreeDirty,
	fetchTreePath,
	fetchTreeSnapshot,
	insertTreeNodeBefore,
	listTreeGrafts,
	reparentTreeNode,
	restoreTreeNodeReply,
	setTreeLeaf,
	spliceTreeNode,
	stepTreeSession,
	submitTreeTurn,
	subscribeTreeSession,
	undoTreeSurgery,
	writeTreeNodeContent,
	writeTreeNodeReply,
	type TreeDirtyEntry,
	type TreeDirtyList,
	type TreeEvent,
	type TreeNodeChange,
	type TreeNodeView,
	type TreePathEntry,
	type TreePoolView,
	type TreeSnapshot,
	type TreeStepHandle,
	type TreeTurnTool,
} from '#lib/services/conversation-tree';

export interface TreeStepState {
	jobId: string;
	mode: string;
	plan: string[];
	done: number;
	total: number;
}

function errorText(cause: unknown): string {
	return cause instanceof Error ? cause.message : String(cause);
}

/** Flatten the message body parts a transcript can render. */
function flattenContent(content: unknown): string {
	if (typeof content === 'string') return content;
	if (!Array.isArray(content)) return '';
	const parts: string[] = [];
	for (const part of content) {
		if (typeof part !== 'object' || part === null) continue;
		const value = part as Record<string, unknown>;
		if (value.type === 'text' && typeof value.text === 'string') parts.push(value.text);
		if (value.type === 'thinking' && typeof value.thinking === 'string') parts.push(value.thinking);
		if (value.type === 'image_url') parts.push('[image]');
		if (value.type === 'input_audio') parts.push('[audio]');
		if (value.type === 'file') {
			const file = value.file as Record<string, unknown> | undefined;
			const name = typeof file?.filename === 'string' ? file.filename : '';
			parts.push(name ? `[file: ${name}]` : '[file]');
		}
		if (value.type === 'redacted_thinking') parts.push('[redacted thinking]');
		if (value.type === 'native') {
			const native = value.native as Record<string, unknown> | undefined;
			const provider = typeof native?.provider === 'string' ? native.provider : '';
			const kind = typeof native?.kind === 'string' ? native.kind : '';
			const label = [provider, kind].filter(Boolean).join('/');
			parts.push(label ? `[native block: ${label}]` : '[native block]');
		}
	}
	return parts.join('\n');
}

/** Map one projected path entry onto the shared transcript bubble model. */
function toBubble(entry: TreePathEntry): LoopMessage | null {
	if (entry.role !== 'user' && entry.role !== 'reply') return null;
	if (!entry.message || typeof entry.message !== 'object') return null;
	const id = typeof entry.message.id === 'string' ? entry.message.id : '';
	const role = typeof entry.message.role === 'string' ? entry.message.role : 'assistant';
	return {
		id: id || entry.node_id,
		role: role as MessageRole,
		content: flattenContent(entry.message.content),
		createdAt:
			typeof entry.message.timestamp === 'number'
				? new Date(entry.message.timestamp).toISOString()
				: '',
		tokens: null,
		toolName: null,
		thinking: null,
	} satisfies LoopMessage;
}

/**
 * State of one tree-shaped chat session.
 *
 * The snapshot is the structural authority, `/path` is the transcript
 * authority, and the session stream only carries live deltas for the in-flight
 * turn. Nothing is merged from the linear message table.
 */
export class TreeSessionStore {
	sessionId = $state<string | null>(null);
	/** Owning directory of the open session; every request carries it so parallel sessions in different workspaces stay isolated. */
	sessionDirectory = $state<string | undefined>(undefined);
	snapshot = $state<TreeSnapshot | null>(null);
	path = $state<TreePathEntry[]>([]);
	selectedNodeId = $state<string | null>(null);
	inflight = $state<{ turnId: string; nodeId: string; text: string; reasoning: string } | null>(
		null,
	);
	tools = $state<TreeTurnTool[]>([]);
	error = $state('');
	/** Terminal state of the last settled turn, kept until the next turn
	 * starts so the tail can render it the way the linear stream does. */
	lastOutcome = $state<'completed' | 'failed' | 'cancelled' | null>(null);
	/** Failure text of the settled turn; survives the path refresh that
	 * clears `error` right after the turn ends. */
	lastError = $state('');
	/** Most recent workspace collaboration notice (file conflict or lock wait/block). */
	workspaceNotice = $state('');
	loading = $state(false);
	step = $state<TreeStepState | null>(null);
	streamState = $state<'closed' | 'connecting' | 'open' | 'reconnecting'>('closed');

	private streamAbort: AbortController | null = null;
	private pathAbort: AbortController | null = null;
	private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
	private opening: { sessionId: string; promise: Promise<void> } | null = null;
	private pathToken = 0;
	private loadToken = 0;
	private refreshQueued = false;
	private reconnectAttempt = 0;
	/** `Retry-After` wait hint from the last failed handshake, consumed by
	 * the next reconnect so a rate-limited client waits what the server
	 * asked for instead of the plain backoff curve. */
	private retryHintMs: number | null = null;
	/** Version of the snapshot the tree is currently built from. */
	private loadedVersion = 0;

	version = $derived(this.snapshot?.version ?? 0);
	activeLeaf = $derived(this.snapshot?.active_leaf ?? null);
	busy = $derived(this.inflight !== null || this.step !== null);
	nodes = $derived(this.snapshot?.nodes ?? []);
	pool = $derived<TreePoolView[]>(this.snapshot?.pool ?? []);
	dirtyCount = $derived(this.snapshot?.dirty.entries.length ?? 0);

	/** Live nodes of the active path, excluding tool traces and context rows. */
	bubbles = $derived.by(() =>
		this.path.map(toBubble).filter((message): message is LoopMessage => message !== null),
	);

	/** Leaves of the tree, excluding deleted nodes and the virtual root. */
	leaves = $derived(leafNodes(this.nodes));

	/** Preview node against the active leaf: the two pointers the UI must tell apart. */
	preview: PreviewState = $derived(previewState(this.nodes, this.selectedNodeId, this.activeLeaf));

	/** Siblings of the active leaf, for the branch position shown in the transcript. */
	activeSiblingCount = $derived(siblingCount(this.nodes, this.activeLeaf));

	nodeById = $derived(new SvelteMap(this.nodes.map((node) => [node.id, node])));

	/** Selected node drives the preview path and the parent of the next turn. */
	selectNode(nodeId: string | null): void {
		this.selectedNodeId = nodeId;
		if (!this.sessionId) return;
		if (nodeId === null) {
			this.path = [];
			return;
		}
		void this.loadPath(nodeId);
	}

	/** Open one tree session and start following its events. */
	async open(sessionId: string, directory?: string): Promise<void> {
		if (this.sessionId === sessionId && this.snapshot) return;
		if (this.opening?.sessionId === sessionId) return this.opening.promise;
		this.close();
		this.sessionId = sessionId;
		this.sessionDirectory = directory;
		this.error = '';
		this.workspaceNotice = '';
		this.inflight = null;
		this.tools = [];
		this.step = null;
		this.selectedNodeId = null;
		this.path = [];
		const promise = this.load(sessionId).then(() => {
			if (this.sessionId === sessionId) this.connect(sessionId);
		});
		this.opening = { sessionId, promise };
		try {
			await promise;
		} finally {
			if (this.opening?.promise === promise) this.opening = null;
		}
	}

	/** Stop watching the current session and drop its state. */
	close(): void {
		this.streamAbort?.abort();
		this.streamAbort = null;
		this.pathAbort?.abort();
		this.pathAbort = null;
		if (this.reconnectTimer !== null) {
			clearTimeout(this.reconnectTimer);
			this.reconnectTimer = null;
		}
		this.loadToken += 1;
		this.pathToken += 1;
		this.opening = null;
		this.sessionId = null;
		this.sessionDirectory = undefined;
		this.snapshot = null;
		this.path = [];
		this.selectedNodeId = null;
		this.inflight = null;
		this.tools = [];
		this.step = null;
		this.error = '';
		this.workspaceNotice = '';
		this.lastOutcome = null;
		this.lastError = '';
		this.loading = false;
		this.streamState = 'closed';
		this.reconnectAttempt = 0;
		this.loadedVersion = 0;
	}

	/** Re-read the snapshot and the selected path. */
	async refresh(): Promise<void> {
		const id = this.sessionId;
		if (!id) return;
		await this.load(id);
	}

	/** Directory override for this session's requests (`undefined` = main connection). */
	private dir(): string | undefined {
		return this.sessionDirectory;
	}

	private async load(sessionId: string): Promise<void> {
		const token = ++this.loadToken;
		this.loading = true;
		// The path only needs a leaf, so it can be requested alongside the
		// snapshot instead of after it: the snapshot decides which leaf is
		// authoritative, and a stale requested leaf simply refetches below.
		const requested = this.selectedNodeId;
		const pathRequest = fetchTreePath(sessionId, requested ?? undefined, this.dir()).catch(
			() => null,
		);
		try {
			const snapshot = await fetchTreeSnapshot(sessionId, undefined, this.dir());
			if (token !== this.loadToken || this.sessionId !== sessionId) return;
			this.snapshot = snapshot;
			this.loadedVersion = snapshot.version;
			this.error = '';
			const selected =
				requested && snapshot.nodes.some((node) => node.id === requested)
					? requested
					: (snapshot.active_leaf ?? null);
			this.selectedNodeId = selected;
			if (snapshot.inflight) {
				this.inflight = {
					turnId: snapshot.inflight.turn_id,
					nodeId: snapshot.inflight.node_id,
					text: snapshot.inflight.text,
					reasoning: snapshot.inflight.reasoning,
				};
			}
			const path = await pathRequest;
			if (token !== this.loadToken || this.sessionId !== sessionId) return;
			if (!selected) {
				this.path = [];
			} else if (path && (requested === null || selected === requested)) {
				// Without a requested leaf the server already answered with the
				// active path, which is exactly the selection resolved above.
				this.path = path;
			} else {
				await this.loadPath(selected, true);
			}
		} catch (cause) {
			if (token !== this.loadToken || this.sessionId !== sessionId) return;
			this.error = errorText(cause);
		} finally {
			if (token === this.loadToken) this.loading = false;
		}
	}

	private async loadPath(leaf: string, force = false): Promise<void> {
		const id = this.sessionId;
		if (!id) return;
		const token = ++this.pathToken;
		this.pathAbort?.abort();
		const controller = new AbortController();
		this.pathAbort = controller;
		try {
			const path = await fetchTreePath(id, leaf, this.dir());
			if (token !== this.pathToken || this.sessionId !== id || controller.signal.aborted) return;
			this.path = path;
			if (!force) this.selectedNodeId = leaf;
		} catch (cause) {
			if (token !== this.pathToken || controller.signal.aborted) return;
			this.error = errorText(cause);
		}
	}

	private connect(sessionId: string): void {
		this.streamAbort?.abort();
		const controller = new AbortController();
		this.streamAbort = controller;
		this.streamState = this.reconnectAttempt === 0 ? 'connecting' : 'reconnecting';
		void subscribeTreeSession(
			sessionId,
			(event, data) => {
				if (controller.signal.aborted || this.sessionId !== sessionId) return;
				const decoded = decodeTreeEvent(event, data);
				if (decoded) this.apply(decoded);
			},
			controller.signal,
			this.dir(),
		).finally(() => {
			if (controller.signal.aborted || this.sessionId !== sessionId) return;
			this.streamState = 'reconnecting';
			const delay = reconnectDelay(this.reconnectAttempt, Math.random, this.retryHintMs);
			this.retryHintMs = null;
			this.reconnectAttempt += 1;
			this.reconnectTimer = setTimeout(() => {
				this.reconnectTimer = null;
				if (this.sessionId === sessionId) this.connect(sessionId);
			}, delay);
		});
	}

	private apply(event: TreeEvent): void {
		switch (event.kind) {
			case 'snapshot': {
				const previousVersion = this.loadedVersion;
				this.snapshot = event.snapshot;
				this.loadedVersion = event.snapshot.version;
				this.error = '';
				this.tools = [];
				this.lastOutcome = null;
				this.lastError = '';
				this.streamState = 'open';
				this.reconnectAttempt = 0;
				if (event.snapshot.inflight) {
					this.inflight = {
						turnId: event.snapshot.inflight.turn_id,
						nodeId: event.snapshot.inflight.node_id,
						text: event.snapshot.inflight.text,
						reasoning: event.snapshot.inflight.reasoning,
					};
				}
				if (!this.selectedNodeId) {
					this.selectedNodeId = event.snapshot.active_leaf ?? null;
				}
				// The stream head is a snapshot, so a reconnect reconciles the
				// structure for free; the projected path still has to catch up
				// when the tree moved while the stream was down.
				if (
					previousVersion > 0 &&
					event.snapshot.version > previousVersion &&
					this.selectedNodeId
				) {
					void this.loadPath(this.selectedNodeId, true);
				}
				break;
			}
			case 'turn.started':
				this.inflight = {
					turnId: event.turnId,
					nodeId: event.nodeId,
					text: '',
					reasoning: '',
				};
				this.tools = [];
				this.lastOutcome = null;
				this.lastError = '';
				this.workspaceNotice = '';
				break;
			case 'turn.delta':
				if (this.inflight?.turnId === event.turnId) {
					this.inflight = { ...this.inflight, text: this.inflight.text + event.content };
				}
				break;
			case 'turn.reasoning':
				if (this.inflight?.turnId === event.turnId) {
					this.inflight = {
						...this.inflight,
						reasoning: this.inflight.reasoning + event.content,
					};
				}
				break;
			case 'turn.tool': {
				const key = `${event.tool.callId}:${event.tool.turnId}`;
				this.tools = [
					...this.tools.filter((tool) => `${tool.callId}:${tool.turnId}` !== key),
					event.tool,
				].slice(-50);
				break;
			}
			case 'turn.completed':
			case 'turn.failed':
			case 'turn.cancelled': {
				// The settled turn keeps its terminal state until the next one
				// starts, so the tail can present it the way the linear stream
				// does; the path refresh clears `error`, hence the copy.
				if (event.kind === 'turn.failed') {
					this.error = event.error;
					const cancelled = event.reason === 'cancelled';
					this.lastOutcome = cancelled ? 'cancelled' : 'failed';
					this.lastError = cancelled ? '' : event.error;
				} else {
					this.lastOutcome = event.kind === 'turn.cancelled' ? 'cancelled' : 'completed';
					this.lastError = '';
				}
				this.inflight = null;
				this.selectedNodeId = event.nodeId;
				this.scheduleRefresh();
				break;
			}
			case 'tree.changed':
				// Reload only when the structure moved past the snapshot the
				// tree was built from; a stale frame never costs a round trip.
				if (event.version > this.loadedVersion) this.scheduleRefresh();
				break;
			case 'dirty.changed': {
				if (event.version < this.loadedVersion) break;
				// The frame carries the whole stale list, so stale badges are
				// repainted locally; only a frame without it costs a snapshot.
				if (event.entries === null) {
					this.scheduleRefresh();
					break;
				}
				this.applyDirty(event.entries, event.version, event.otherBranches);
				break;
			}
			case 'step.started':
				this.step = {
					jobId: event.jobId,
					mode: event.mode,
					plan: event.plan,
					done: 0,
					total: event.plan.length,
				};
				break;
			case 'step.progress':
				if (this.step?.jobId === event.jobId) {
					this.step = { ...this.step, done: event.done, total: event.total };
				}
				break;
			case 'step.completed':
				this.step = null;
				this.scheduleRefresh();
				break;
			case 'workspace.conflict':
				this.workspaceNotice = event.notice;
				break;
			case 'workspace.lock':
				if (event.action === 'waiting' || event.action === 'timed_out') {
					this.workspaceNotice = `Workspace lock ${event.action}: ${event.resources.join(', ')}`;
				}
				break;
			case 'error':
				this.error = event.message;
				this.retryHintMs = event.retryAfterMs;
				break;
		}
	}

	private scheduleRefresh(): void {
		if (this.refreshQueued) return;
		this.refreshQueued = true;
		queueMicrotask(() => {
			this.refreshQueued = false;
			void this.refresh();
		});
	}

	/**
	 * Repaint stale badges from a dirty frame: replace the stale list and flip
	 * the per-node flag, leaving every other node reference untouched so the
	 * canvas does not re-layout on a badge change.
	 */
	private applyDirty(entries: TreeDirtyEntry[], version: number, otherBranches: number): void {
		const snapshot = this.snapshot;
		if (!snapshot) return;
		const stale = new SvelteSet(entries.map((entry) => entry.node_id));
		this.snapshot = {
			...snapshot,
			version: Math.max(snapshot.version, version),
			dirty: { entries, other_branches: otherBranches },
			nodes: snapshot.nodes.map((node) =>
				node.dirty === stale.has(node.id) ? node : { ...node, dirty: stale.has(node.id) },
			),
		};
	}

	/**
	 * Fall back from a preview that was not used. A failed send leaves the
	 * aim armed, and the next message would silently grow under an abandoned
	 * node, so the effective leaf becomes the preview again.
	 */
	private revertPreview(): void {
		const leaf = this.activeLeaf;
		if (!this.preview.diverged || !leaf) return;
		this.selectedNodeId = leaf;
		void this.loadPath(leaf, true);
	}

	/** Submit a turn under the selected node (or the active leaf). */
	async send(body: {
		profileId: string;
		message: string;
		images?: ImagePayload[];
		parent?: string;
	}): Promise<boolean> {
		const id = this.sessionId;
		if (!id || this.busy) return false;
		this.error = '';
		try {
			const parent = body.parent ?? this.selectedNodeId ?? undefined;
			const handle = await submitTreeTurn(
				id,
				{
					profileId: body.profileId,
					message: body.message,
					...(parent ? { parent } : {}),
					...(body.images && body.images.length > 0 ? { images: body.images } : {}),
					...(this.version > 0 ? { ifVersion: this.version } : {}),
				},
				this.dir(),
			);
			this.inflight = {
				turnId: handle.turn_id,
				nodeId: handle.node_id,
				text: '',
				reasoning: '',
			};
			this.selectedNodeId = handle.node_id;
			this.tools = [];
			this.lastOutcome = null;
			this.lastError = '';
			return true;
		} catch (cause) {
			this.error = errorText(cause);
			this.revertPreview();
			return false;
		}
	}

	async stop(): Promise<void> {
		const id = this.sessionId;
		if (!id) return;
		try {
			if (this.step) {
				await cancelTreeStep(id, this.step.jobId, this.dir());
				this.step = null;
			}
			if (this.inflight) {
				await cancelTreeTurn(id, this.inflight.turnId, this.dir());
				this.inflight = null;
			}
			await this.refresh();
		} catch (cause) {
			this.error = errorText(cause);
		}
	}

	async setActiveLeaf(nodeId: string): Promise<void> {
		const id = this.sessionId;
		if (!id || this.busy) return;
		try {
			this.snapshot = this.snapshot ? { ...this.snapshot, active_leaf: nodeId } : this.snapshot;
			this.selectedNodeId = nodeId;
			await setTreeLeaf(id, nodeId, this.version, this.dir());
			await this.refresh();
		} catch (cause) {
			this.error = errorText(cause);
			await this.refresh();
		}
	}

	async stepNode(nodeId: string): Promise<void> {
		await this.runStep({ mode: 'single', nodeId });
	}

	async stepForward(): Promise<void> {
		await this.runStep({ mode: 'forward', leaf: this.selectedNodeId ?? undefined });
	}

	private async runStep(body: {
		mode: 'single' | 'forward';
		nodeId?: string;
		leaf?: string;
	}): Promise<void> {
		const id = this.sessionId;
		if (!id || this.busy) return;
		try {
			const handle: TreeStepHandle = await stepTreeSession(
				id,
				{
					...body,
					...(this.snapshot?.profile_id ? { profileId: this.snapshot.profile_id } : {}),
					ifVersion: this.version,
				},
				this.dir(),
			);
			this.step = {
				jobId: handle.job_id,
				mode: body.mode,
				plan: handle.plan,
				done: 0,
				total: handle.plan.length,
			};
			await this.refresh();
		} catch (cause) {
			this.error = errorText(cause);
		}
	}

	async editNode(nodeId: string, text: string): Promise<void> {
		await this.mutate((id, version) =>
			editTreeNodeBranch(id, nodeId, { text, ifVersion: version }, this.dir()).then((result) => ({
				version: result.version,
				dirty: 0,
				restale: [],
			})),
		);
	}

	async rewriteNode(nodeId: string, text: string): Promise<void> {
		await this.mutate((id, version) =>
			writeTreeNodeContent(id, nodeId, { text, ifVersion: version }, this.dir()),
		);
	}

	async writeReply(nodeId: string, text: string): Promise<void> {
		await this.mutate((id, version) =>
			writeTreeNodeReply(id, nodeId, { text, ifVersion: version }, this.dir()),
		);
	}

	async deleteNode(nodeId: string): Promise<void> {
		await this.mutate((id, version) => deleteTreeNode(id, nodeId, version, this.dir()));
	}

	async discardReply(nodeId: string): Promise<void> {
		await this.mutate((id, version) => discardTreeNodeReply(id, nodeId, version, this.dir()));
	}

	async restoreReply(nodeId: string): Promise<void> {
		await this.mutate((id, version) => restoreTreeNodeReply(id, nodeId, version, this.dir()));
	}

	async deleteSession(): Promise<boolean> {
		const sessionId = this.sessionId;
		if (!sessionId) return false;
		try {
			await deleteTreeSession(sessionId, this.dir());
			this.close();
			return true;
		} catch (cause) {
			this.error = errorText(cause);
			return false;
		}
	}

	async insertBefore(nodeId: string, text: string, premise = false): Promise<void> {
		await this.mutate((id, version) =>
			insertTreeNodeBefore(id, nodeId, { text, premise, ifVersion: version }, this.dir()).then(
				(result) => ({
					version: result.version,
					dirty: 0,
					restale: [],
				}),
			),
		);
	}

	async spliceNode(nodeId: string): Promise<void> {
		await this.mutate((id, version) => spliceTreeNode(id, nodeId, version, this.dir()));
	}

	async reparentNode(nodeId: string, newParent: string): Promise<void> {
		await this.mutate((id, version) =>
			reparentTreeNode(id, nodeId, { newParent, ifVersion: version }, this.dir()),
		);
	}

	async detachNode(nodeId: string, label?: string, carryPrefix = true): Promise<void> {
		await this.mutate((id, version) =>
			detachTreeSubtree(id, { nodeId, label, carryPrefix, ifVersion: version }, this.dir()).then(
				(result) => ({
					version: result.version,
					dirty: 0,
					restale: [],
				}),
			),
		);
	}

	async attachGraft(graftId: string, parent: string): Promise<void> {
		await this.mutate((id, version) =>
			attachTreeGraft(id, { graftId, parent, ifVersion: version }, this.dir()).then((result) => ({
				version: result.version,
				dirty: 0,
				restale: [],
			})),
		);
	}

	async acknowledgeNode(nodeId: string): Promise<void> {
		await this.mutate((id, version) => acknowledgeTreeNode(id, nodeId, version, this.dir()));
	}

	async undo(): Promise<void> {
		await this.mutate((id, version) => undoTreeSurgery(id, version, this.dir()));
	}

	async refreshGrafts(): Promise<TreePoolView[]> {
		const id = this.sessionId;
		if (!id) return [];
		try {
			return await listTreeGrafts(id, this.dir());
		} catch (cause) {
			this.error = errorText(cause);
			return [];
		}
	}

	async refreshDirty(): Promise<TreeDirtyList | null> {
		const id = this.sessionId;
		if (!id) return null;
		try {
			return await fetchTreeDirty(id, this.selectedNodeId ?? undefined, this.dir());
		} catch (cause) {
			this.error = errorText(cause);
			return null;
		}
	}

	private async mutate(
		operation: (sessionId: string, version: number) => Promise<TreeNodeChange>,
	): Promise<void> {
		const id = this.sessionId;
		if (!id) return;
		if (this.busy) return;
		try {
			const change = await operation(id, this.version);
			if (this.snapshot && change.version > this.snapshot.version) {
				this.snapshot = { ...this.snapshot, version: change.version };
			}
			await this.refresh();
		} catch (cause) {
			this.error = errorText(cause);
			await this.refresh();
		}
	}

	/** Whether the node can be removed: root and premise rules live here. */
	canDelete(node: TreeNodeView): boolean {
		return node.id !== 'root' && !node.deleted;
	}
}
