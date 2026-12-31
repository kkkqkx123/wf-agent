import { API_BASE_URL, resolveApiKey } from '#lib/api/client';
import {
	createLspSession,
	fetchLspConnectTicket,
	resolveLspSessions,
	type LspSessionInfo,
} from '#lib/services/lsp';
import { parentDirOf, rootRelForSession, wfUriForRelPath } from './lsp-uri';

/**
 * Semantic token legend shared by the initialize capabilities and
 * the Monaco semantic-tokens provider, so both sides agree on the
 * type/modifier indices the server encodes.
 */
export const SEMANTIC_TOKEN_TYPES: readonly string[] = [
	'namespace',
	'type',
	'class',
	'enum',
	'interface',
	'struct',
	'typeParameter',
	'parameter',
	'variable',
	'property',
	'enumMember',
	'event',
	'function',
	'method',
	'macro',
	'keyword',
	'modifier',
	'comment',
	'string',
	'number',
	'regexp',
	'operator',
	'decorator',
];

export const SEMANTIC_TOKEN_MODIFIERS: readonly string[] = [
	'declaration',
	'definition',
	'readonly',
	'static',
	'deprecated',
	'abstract',
	'async',
	'modification',
	'documentation',
	'defaultLibrary',
];

/**
 * Hand-rolled JSON-RPC client over the LSP session websocket.
 *
 * One client exists per pooled backend session (resolved per file,
 * so nested roots each get their own). It owns the session REST
 * handshake and the websocket, forwards requests/notifications,
 * answers server-to-client requests with registered handlers (plus
 * protocol defaults), and tracks open documents so edits can be sent
 * incrementally. It deliberately avoids a general language-client
 * framework dependency: the IDE only needs this narrow surface, and
 * Monaco providers live in `lsp-providers.ts`.
 */

export type LspNotificationHandler = (params: unknown) => void;
export type LspRequestHandler = (params: unknown) => unknown | Promise<unknown>;

/** Structural subset of Monaco's CancellationToken used here. */
export interface LspCancellationToken {
	isCancellationRequested?: boolean;
	onCancellationRequested?: (callback: () => void) => { dispose(): void };
}

interface PendingRequest {
	resolve: (value: unknown) => void;
	reject: (error: Error) => void;
}

const REQUEST_TIMEOUT_MS = 30_000;
const RECONNECT_DELAY_MS = 1_500;

export class LspClient {
	readonly conn: string;
	readonly languageId: string;

	private session: LspSessionInfo | null = null;
	private ws: WebSocket | null = null;
	private connectPromise: Promise<boolean> | null = null;
	private initializedFlag = false;
	private everInitialized = false;
	private disposed = false;
	private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
	private lastPathHint: string | undefined;

	private readyPromise: Promise<boolean>;
	private readyResolve: ((ready: boolean) => void) | null = null;

	private readonly pending = new Map<string | number, PendingRequest>();
	private nextId = 1;
	private readonly notificationHandlers = new Map<string, Set<LspNotificationHandler>>();
	private readonly requestHandlers = new Map<string, LspRequestHandler>();
	private readonly reconnectCallbacks = new Set<() => void>();

	/** Server capabilities from the initialize result, if known. */
	private serverCaps: Record<string, unknown> | null = null;

	private readonly docVersions = new Map<string, number>();
	private readonly docTexts = new Map<string, string>();
	private readonly openDocs = new Set<string>();

	constructor(conn: string, languageId: string, session?: LspSessionInfo | null) {
		this.conn = conn;
		this.languageId = languageId;
		this.session = session ?? null;
		this.readyPromise = new Promise<boolean>((resolve) => {
			this.readyResolve = resolve;
		});
		this.registerDefaultRequestHandlers();
	}

	private registerDefaultRequestHandlers(): void {
		// Servers probe these during ordinary sessions. Configuration
		// answers are empty items (the bridge pins roots/capabilities
		// itself); registrations and progress tokens are acknowledged.
		this.onRequest('workspace/configuration', (params) => {
			const items = (params as { items?: unknown[] } | null)?.items;
			return Array.isArray(items) ? items.map(() => null) : [];
		});
		this.onRequest('client/registerCapability', () => null);
		this.onRequest('client/unregisterCapability', () => null);
		this.onRequest('window/workDoneProgress/create', () => null);
		this.onRequest('window/showMessageRequest', () => null);
		this.onRequest('workspace/applyEdit', () => ({ applied: false }));
	}

	/** Whether this client currently has the document open. */
	hasDocument(uri: string): boolean {
		return this.openDocs.has(uri);
	}

	/** Resolves true once the initialize handshake completed. */
	ready(): Promise<boolean> {
		return this.readyPromise;
	}

	isInitialized(): boolean {
		return this.initializedFlag;
	}

	sessionInfo(): LspSessionInfo | null {
		return this.session;
	}

	/** Workspace-relative session root once known ('' = connection root). */
	rootRel(): string | null {
		return this.session ? rootRelForSession(this.conn, this.session.root) : null;
	}

	onReconnect(callback: () => void): () => void {
		this.reconnectCallbacks.add(callback);
		return () => {
			this.reconnectCallbacks.delete(callback);
		};
	}

	/**
	 * Connect (or reuse the in-flight attempt). Returns false when the
	 * backend has no server for this language, the workspace is
	 * untrusted, or the socket never opens; the editor then simply
	 * keeps its built-in highlighting.
	 */
	async connect(pathHint?: string): Promise<boolean> {
		if (this.disposed) return false;
		if (pathHint) this.lastPathHint = pathHint;
		if (this.initializedFlag && this.ws?.readyState === WebSocket.OPEN) return true;
		if (this.connectPromise) return this.connectPromise;
		this.connectPromise = this.openSocket().then((ok) => {
			this.connectPromise = null;
			return ok;
		});
		return this.connectPromise;
	}

	private async openSocket(): Promise<boolean> {
		try {
			if (!this.session) {
				this.session = await createLspSession(
					{ languageId: this.languageId, path: this.lastPathHint },
					this.conn || undefined,
				);
			}
			const sessionId = this.session.id;
			const ticket = await fetchLspConnectTicket(sessionId, this.conn || undefined);
			if (this.disposed) return false;

			const url = new URL(
				`${API_BASE_URL}/api/v1/lsp/sessions/${sessionId}/connect`,
				window.location.href,
			);
			if (ticket) {
				url.searchParams.set('ticket', ticket);
			} else {
				const key = resolveApiKey();
				if (key) url.searchParams.set('api_key', key);
			}
			if (this.conn) url.searchParams.set('directory', this.conn);
			url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';

			const socket = new WebSocket(url.toString());
			this.ws = socket;
			const opened = await new Promise<boolean>((resolve) => {
				const settle = (ok: boolean) => resolve(ok);
				socket.onopen = () => settle(true);
				socket.onerror = () => settle(false);
				socket.onclose = () => settle(false);
			});
			if (!opened || this.disposed) {
				this.readyResolve?.(false);
				return false;
			}

			socket.onclose = () => this.handleClose();
			socket.onmessage = (event: MessageEvent) => {
				if (typeof event.data === 'string') this.handleMessage(event.data);
			};
			socket.onerror = () => {
				try {
					socket.close();
				} catch {
					// The close handler owns reconnection.
				}
			};

			const initResult = await this.sendRequest<Record<string, unknown>>(
				'initialize',
				this.initializeParams(),
			);
			const caps = initResult?.capabilities;
			this.serverCaps =
				caps !== null && typeof caps === 'object' ? (caps as Record<string, unknown>) : null;
			this.notify('initialized', {});
			const wasInitialized = this.everInitialized;
			this.initializedFlag = true;
			this.everInitialized = true;
			this.readyResolve?.(true);
			if (wasInitialized) {
				for (const callback of this.reconnectCallbacks) {
					try {
						callback();
					} catch {
						// A resync hook must never break the handshake.
					}
				}
			}
			return true;
		} catch {
			this.readyResolve?.(false);
			return false;
		}
	}

	private initializeParams(): Record<string, unknown> {
		const rootName = this.conn ? this.conn.split('/').filter(Boolean).pop() : undefined;
		return {
			processId: null,
			rootUri: wfUriForRelPath(''),
			workspaceFolders: [{ uri: wfUriForRelPath(''), name: rootName ?? 'workspace' }],
			capabilities: {
				general: { positionEncodings: ['utf-16'] },
				textDocument: {
					synchronization: {
						didOpen: true,
						didChange: 2,
						didSave: true,
						dynamicRegistration: false,
					},
					publishDiagnostics: {
						relatedInformation: true,
						versionSupport: true,
						tagSupport: { valueSet: [1, 2] },
					},
					hover: { contentFormat: ['markdown', 'plaintext'] },
					completion: {
						completionItem: {
							snippetSupport: true,
							documentationFormat: ['markdown', 'plaintext'],
							insertReplaceSupport: true,
							labelDetailsSupport: true,
							tagSupport: { valueSet: [1] },
							resolveSupport: {
								properties: ['documentation', 'detail', 'additionalTextEdits'],
							},
						},
					},
					definition: { linkSupport: true },
					declaration: { linkSupport: true },
					implementation: { linkSupport: true },
					typeDefinition: { linkSupport: true },
					references: {},
					foldingRange: { lineFoldingOnly: false },
					selectionRange: {},
					linkedEditingRange: {},
					rangeFormatting: {},
					onTypeFormatting: {},
					documentHighlight: {},
					documentLink: { tooltipSupport: false },
					codeLens: {},
					colorProvider: {},
					diagnostic: { relatedDocumentSupport: false },
					documentSymbol: { hierarchicalDocumentSymbolSupport: true },
					formatting: {},
					signatureHelp: {
						signatureInformation: {
							documentationFormat: ['markdown', 'plaintext'],
							parameterInformation: { labelOffsetSupport: true },
						},
					},
					rename: { prepareSupport: true },
					codeAction: {
						codeActionLiteralSupport: {
							codeActionKind: {
								valueSet: [
									'',
									'quickfix',
									'refactor',
									'refactor.extract',
									'refactor.inline',
									'refactor.rewrite',
									'source',
									'source.organizeImports',
									'source.fixAll',
								],
							},
						},
						dataSupport: true,
						isPreferredSupport: true,
						resolveSupport: { properties: ['edit'] },
					},
					semanticTokens: {
						multilineTokenSupport: true,
						requests: { range: true, full: true, fullDelta: true },
						tokenTypes: [...SEMANTIC_TOKEN_TYPES],
						tokenModifiers: [...SEMANTIC_TOKEN_MODIFIERS],
						formats: ['relative'],
					},
					inlayHint: { resolveSupport: { properties: ['label', 'tooltip', 'textEdits'] } },
				},
				window: {
					showDocument: { support: true },
					workDoneProgress: true,
					showMessage: { messageActionItem: { additionalPropertiesSupport: false } },
				},
				workspace: {
					symbol: { resolveSupport: { properties: ['location'] } },
					semanticTokens: { refreshSupport: true },
					inlayHint: { refreshSupport: true },
					diagnostic: { refreshSupport: true },
					applyEdit: true,
					configuration: true,
					workspaceFolders: true,
					workspaceEdit: { documentChanges: true },
					didChangeWatchedFiles: {
						dynamicRegistration: true,
						relativePatternSupport: true,
					},
				},
			},
		};
	}

	private handleClose(): void {
		this.ws = null;
		this.initializedFlag = false;
		for (const [id, pending] of this.pending) {
			pending.reject(new Error('LSP websocket closed'));
			this.pending.delete(id);
		}
		if (this.disposed || !this.everInitialized) return;
		// One automatic reconnect per drop; failed attempts settle via
		// connect() returning false and stay quiet until the next
		// ensure call from the editor.
		this.reconnectTimer = setTimeout(() => {
			this.reconnectTimer = null;
			if (!this.disposed) void this.connect(this.lastPathHint);
		}, RECONNECT_DELAY_MS);
	}

	private handleMessage(raw: string): void {
		let message: {
			id?: unknown;
			method?: unknown;
			params?: unknown;
			result?: unknown;
			error?: unknown;
		};
		try {
			message = JSON.parse(raw) as typeof message;
		} catch {
			return;
		}
		const method = typeof message.method === 'string' ? message.method : undefined;
		const hasId = message.id !== undefined && message.id !== null;
		if (method && hasId) {
			void this.answerServerRequest(message.id as string | number, method, message.params);
			return;
		}
		if (method === 'wf-lsp/serverExited') {
			// The pooled server process died under a live socket.
			// Closing drives the reconnect path, which re-ensures
			// the session (backend respawns and replays documents)
			// and re-runs initialize.
			try {
				this.ws?.close();
			} catch {
				// The close handler owns reconnection.
			}
			return;
		}
		if (method) {
			const handlers = this.notificationHandlers.get(method);
			if (handlers) {
				for (const handler of handlers) {
					try {
						handler(message.params);
					} catch {
						// Notification handlers are observers.
					}
				}
			}
			return;
		}
		if (hasId) {
			const pending = this.pending.get(message.id as string | number);
			if (!pending) return;
			this.pending.delete(message.id as string | number);
			if (message.error !== undefined && message.error !== null) {
				const text =
					typeof (message.error as { message?: unknown }).message === 'string'
						? (message.error as { message: string }).message
						: 'LSP request failed';
				pending.reject(new Error(text));
			} else {
				pending.resolve(message.result ?? null);
			}
		}
	}

	private async answerServerRequest(
		id: string | number,
		method: string,
		params: unknown,
	): Promise<void> {
		const handler = this.requestHandlers.get(method);
		const send = (payload: Record<string, unknown>) => {
			this.sendRaw(JSON.stringify({ jsonrpc: '2.0', id, ...payload }));
		};
		if (!handler) {
			send({ error: { code: -32601, message: `method not handled by LSP client: ${method}` } });
			return;
		}
		try {
			const result = await handler(params);
			send({ result: result ?? null });
		} catch (error) {
			send({
				error: {
					code: -32603,
					message: error instanceof Error ? error.message : String(error),
				},
			});
		}
	}

	private sendRaw(text: string): void {
		try {
			if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(text);
		} catch {
			// The close handler owns recovery.
		}
	}

	/** Whether the server declared a top-level capability truthily.
	 * Unknown capabilities (no initialize result yet) count as
	 * available so early calls are not silently suppressed. */
	hasCapability(key: string): boolean {
		if (!this.serverCaps) return true;
		const value = this.serverCaps[key];
		return value === true || (typeof value === 'object' && value !== null);
	}

	/** Raw capability value from the initialize result, if any. */
	capability(key: string): unknown {
		return this.serverCaps?.[key];
	}

	/** Whether the server asks for document text in `textDocument/didSave`. */
	saveIncludesText(): boolean {
		const sync = this.serverCaps?.textDocumentSync;
		if (sync === null || typeof sync !== 'object') return false;
		const save = (sync as { save?: unknown }).save;
		if (save === null || typeof save !== 'object') return false;
		return (save as { includeText?: unknown }).includeText === true;
	}

	/** Whether the server's pull diagnostics depend on other files. */
	diagnosticInterFileDependencies(): boolean {
		const provider = this.serverCaps?.diagnosticProvider;
		if (provider === null || typeof provider !== 'object') return false;
		return (provider as { interFileDependencies?: unknown }).interFileDependencies === true;
	}

	/** Whether the server supports incremental semantic token reports. */
	semanticTokensDeltaSupported(): boolean {
		const provider = this.serverCaps?.semanticTokensProvider;
		if (provider === null || typeof provider !== 'object') return false;
		const full = (provider as { full?: unknown }).full;
		if (full === null || typeof full !== 'object') return false;
		return (full as { delta?: unknown }).delta === true;
	}

	/** Declared sync kind (0/1/2), or null when undeclared/unknown. */
	syncKind(): number | null {
		const sync = this.serverCaps?.textDocumentSync;
		if (typeof sync === 'number') return sync;
		if (sync !== null && typeof sync === 'object') {
			const change = (sync as { change?: unknown }).change;
			return typeof change === 'number' ? change : null;
		}
		return null;
	}

	/** Whether a command id may be sent as workspace/executeCommand.
	 * Servers without a declared provider are left unguarded (they
	 * may still legitimately return commands inside results); a
	 * declared provider restricts to its listed ids. */
	allowsCommand(command: string): boolean {
		const provider = this.serverCaps?.executeCommandProvider;
		if (provider === null || typeof provider !== 'object') return true;
		const commands = (provider as { commands?: unknown }).commands;
		if (!Array.isArray(commands)) return false;
		return commands.includes(command);
	}

	/** Send a request and await its correlated response. When a
	 * Monaco cancellation token is supplied, its cancellation
	 * forwards `$/cancelRequest` for this request id. */
	sendRequest<T = unknown>(
		method: string,
		params: unknown,
		token?: LspCancellationToken | null,
	): Promise<T> {
		if (token?.isCancellationRequested) {
			return Promise.reject(new Error(`LSP request ${method} cancelled`));
		}
		if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
			return Promise.reject(new Error('LSP websocket is not open'));
		}
		const id = this.nextId;
		this.nextId += 1;
		return new Promise<T>((resolve, reject) => {
			let subscription: { dispose(): void } | undefined;
			const settle = (done: () => void) => {
				subscription?.dispose();
				done();
			};
			const timer = setTimeout(() => {
				this.pending.delete(id);
				settle(() => reject(new Error(`LSP request ${method} timed out`)));
			}, REQUEST_TIMEOUT_MS);
			this.pending.set(id, {
				resolve: (value) => {
					clearTimeout(timer);
					settle(() => resolve(value as T));
				},
				reject: (error) => {
					clearTimeout(timer);
					settle(() => reject(error));
				},
			});
			subscription = token?.onCancellationRequested?.(() => {
				this.notify('$/cancelRequest', { id });
			});
			this.sendRaw(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
		});
	}

	notify(method: string, params: unknown): void {
		this.sendRaw(JSON.stringify({ jsonrpc: '2.0', method, params }));
	}

	onNotification(method: string, handler: LspNotificationHandler): () => void {
		let set = this.notificationHandlers.get(method);
		if (!set) {
			set = new Set();
			this.notificationHandlers.set(method, set);
		}
		set.add(handler);
		return () => {
			set.delete(handler);
		};
	}

	onRequest(method: string, handler: LspRequestHandler): void {
		this.requestHandlers.set(method, handler);
	}

	// ── document sync ──

	didOpen(uri: string, languageId: string, text: string): void {
		if (!this.initializedFlag) return;
		if (this.openDocs.has(uri)) {
			// Re-attach after a reconnect or editor switch: resync with
			// a full-text change instead of a second didOpen.
			this.didChange(uri, [{ text }], text);
			return;
		}
		this.openDocs.add(uri);
		this.docVersions.set(uri, 1);
		this.docTexts.set(uri, text);
		this.notify('textDocument/didOpen', {
			textDocument: { uri, languageId, version: 1, text },
		});
	}

	didChange(
		uri: string,
		changes: Array<{ range?: unknown; text: string }>,
		fullText?: string,
	): void {
		if (!this.initializedFlag) return;
		if (!this.openDocs.has(uri)) {
			if (fullText !== undefined) this.didOpen(uri, this.languageId, fullText);
			return;
		}
		const version = (this.docVersions.get(uri) ?? 1) + 1;
		this.docVersions.set(uri, version);
		if (fullText !== undefined) this.docTexts.set(uri, fullText);
		const sync = this.syncKind();
		if (sync === 0) return;
		const effective = sync === 1 && fullText !== undefined ? [{ text: fullText }] : changes;
		this.notify('textDocument/didChange', {
			textDocument: { uri, version },
			contentChanges: effective,
		});
	}

	didSave(uri: string): void {
		if (!this.initializedFlag || !this.openDocs.has(uri)) return;
		const text = this.saveIncludesText() ? this.docTexts.get(uri) : undefined;
		this.notify('textDocument/didSave', {
			textDocument: { uri },
			...(text !== undefined ? { text } : {}),
		});
	}

	didClose(uri: string): void {
		if (!this.openDocs.has(uri)) return;
		this.openDocs.delete(uri);
		this.docVersions.delete(uri);
		this.docTexts.delete(uri);
		if (this.initializedFlag) {
			this.notify('textDocument/didClose', { textDocument: { uri } });
		}
		if (this.openDocs.size === 0) {
			// Last document of this client: release the socket so
			// the pooled backend session can idle-reap, and drop
			// the registry entries so a later open builds a fresh
			// client instead of reviving a disposed one.
			this.evictFromRegistry();
			this.dispose();
		}
	}

	private evictFromRegistry(): void {
		const sessionId = this.session?.id;
		if (sessionId && clientsBySession.get(sessionId) === this) {
			clientsBySession.delete(sessionId);
		}
		for (const [key, client] of clientByDir) {
			if (client === this) clientByDir.delete(key);
		}
		for (const [key, list] of clientsByDirList) {
			const remaining = list.filter((client) => client !== this);
			if (remaining.length === 0) clientsByDirList.delete(key);
			else if (remaining.length !== list.length) clientsByDirList.set(key, remaining);
		}
	}

	dispose(): void {
		this.disposed = true;
		if (this.reconnectTimer) {
			clearTimeout(this.reconnectTimer);
			this.reconnectTimer = null;
		}
		for (const [, pending] of this.pending) {
			pending.reject(new Error('LSP client disposed'));
		}
		this.pending.clear();
		this.readyResolve?.(false);
		try {
			this.ws?.close(1000);
		} catch {
			// Already closed.
		}
		this.ws = null;
		this.initializedFlag = false;
	}
}

// Client identity follows the pooled backend session, not the
// (connection, language) pair: a polyglot checkout hosts one server
// per resolved root (Cargo workspace vs package root), and nested
// projects each need their own. Resolution therefore asks the
// backend to ensure a session for the concrete file first (cheap and
// pooled server-side), then reuses the websocket client bound to
// that session id. Directory-level caches keep repeat lookups sync.
const clientsBySession = new Map<string, LspClient>();
const clientByDir = new Map<string, LspClient>();
const clientsByDirList = new Map<string, LspClient[]>();
const pendingByDirList = new Map<string, Promise<LspClient[] | null>>();

function dirKey(conn: string, languageId: string, relPath: string): string {
	return `${conn}\n${languageId}\n${parentDirOf(relPath)}`;
}

function clientForSession(session: LspSessionInfo, conn: string, languageId: string): LspClient {
	let client = clientsBySession.get(session.id);
	if (!client) {
		client = new LspClient(conn, languageId, session);
		clientsBySession.set(session.id, client);
	}
	return client;
}

/**
 * Resolve every client serving one file: ensure its pooled
 * sessions (root resolved server-side from the path, one per
 * matching server entry, preferred first), reuse or create the
 * client bound to each session, and start their connections.
 * Returns null when the backend has no server for the language or
 * the workspace is untrusted.
 */
export async function resolveLspClients(
	conn: string,
	languageId: string,
	relPath: string,
): Promise<LspClient[] | null> {
	const key = dirKey(conn, languageId, relPath);
	const resolvedList = clientsByDirList.get(key);
	if (resolvedList) return resolvedList;
	const pending = pendingByDirList.get(key);
	if (pending) return pending;
	const promise = (async (): Promise<LspClient[] | null> => {
		let sessions: LspSessionInfo[] | null = await resolveLspSessions(
			{ languageId, path: relPath },
			conn || undefined,
		).catch(() => null);
		if (!sessions || sessions.length === 0) {
			try {
				sessions = [await createLspSession({ languageId, path: relPath }, conn || undefined)];
			} catch {
				return null;
			}
		}
		const clients = sessions.map((session) => clientForSession(session, conn, languageId));
		clientsByDirList.set(key, clients);
		if (clients[0]) clientByDir.set(key, clients[0]);
		for (const client of clients) void client.connect(relPath);
		return clients;
	})();
	pendingByDirList.set(key, promise);
	try {
		return await promise;
	} finally {
		pendingByDirList.delete(key);
	}
}

/**
 * Resolve the preferred shared client for one file (first of
 * `resolveLspClients`). Returns null when the backend has no
 * server for the language or the workspace is untrusted.
 */
export async function resolveLspClient(
	conn: string,
	languageId: string,
	relPath: string,
): Promise<LspClient | null> {
	const clients = await resolveLspClients(conn, languageId, relPath);
	return clients?.[0] ?? null;
}

/**
 * Synchronous lookup for provider callbacks. With a path, returns
 * the client already resolved for that file's directory; without,
 * the first client of the connection+language. Providers treat a
 * miss as "not ready yet" and stay silent.
 */
export function findLspClient(
	conn: string,
	languageId: string,
	relPath?: string,
): LspClient | undefined {
	if (relPath !== undefined) {
		return clientByDir.get(dirKey(conn, languageId, relPath));
	}
	for (const client of clientsBySession.values()) {
		if (client.conn === conn && client.languageId === languageId) return client;
	}
	return undefined;
}

/**
 * All resolved clients for one file's directory (multi-server
 * files), preferred first. Empty when unresolved yet.
 */
export function findLspClients(conn: string, languageId: string, relPath?: string): LspClient[] {
	if (relPath !== undefined) {
		return clientsByDirList.get(dirKey(conn, languageId, relPath)) ?? [];
	}
	return [...clientsBySession.values()].filter(
		(client) => client.conn === conn && client.languageId === languageId,
	);
}

/** The client bound to a pooled session id, if any. */
export function findLspClientBySession(sessionId: string): LspClient | undefined {
	return clientsBySession.get(sessionId);
}

/**
 * First initialized client matching the given connection and/or
 * language, for model-less queries (workspace symbols). `conn`
 * empty matches any connection.
 */
export function findAnyLspClient(conn: string, languageId: string): LspClient | undefined {
	for (const client of clientsBySession.values()) {
		if (!client.isInitialized()) continue;
		if (conn && client.conn !== conn) continue;
		if (client.languageId === languageId) return client;
	}
	for (const client of clientsBySession.values()) {
		if (!client.isInitialized()) continue;
		if (conn && client.conn !== conn) continue;
		if (client.hasCapability('workspaceSymbolProvider')) return client;
	}
	return undefined;
}

/** Visit every client of one connection (used for document-close). */
export function forEachLspClientOfConn(conn: string, visit: (client: LspClient) => void): void {
	for (const client of clientsBySession.values()) {
		if (client.conn === conn) visit(client);
	}
}
