import { API_BASE_URL, resolveApiKey } from '#lib/api/client';
import {
	createLspSession,
	fetchLspConnectTicket,
	type LspSessionInfo,
} from '#lib/services/lsp';
import { wfUriForRelPath } from './lsp-uri';

/**
 * Hand-rolled JSON-RPC client over the LSP session websocket.
 *
 * One client exists per (connection, language). It owns the session
 * REST handshake and the websocket, forwards requests/notifications,
 * answers server-to-client requests with registered handlers (plus
 * protocol defaults), and tracks open documents so edits can be sent
 * incrementally. It deliberately avoids a general language-client
 * framework dependency: the IDE only needs this narrow surface, and
 * Monaco providers live in `lsp-providers.ts`.
 */

export type LspNotificationHandler = (params: unknown) => void;
export type LspRequestHandler = (params: unknown) => unknown | Promise<unknown>;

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

	private readonly docVersions = new Map<string, number>();
	private readonly docTexts = new Map<string, string>();
	private readonly openDocs = new Set<string>();

	constructor(conn: string, languageId: string) {
		this.conn = conn;
		this.languageId = languageId;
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

			await this.sendRequest('initialize', this.initializeParams());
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
			workspaceFolders: [
				{ uri: wfUriForRelPath(''), name: rootName ?? 'workspace' },
			],
			capabilities: {
				general: { positionEncodings: ['utf-16'] },
				textDocument: {
					synchronization: {
						didOpen: true,
						didChange: 2,
						didSave: true,
						dynamicRegistration: false,
					},
					publishDiagnostics: { relatedInformation: true, versionSupport: true },
					hover: { contentFormat: ['markdown', 'plaintext'] },
					completion: {
						completionItem: {
							snippetSupport: true,
							documentationFormat: ['markdown', 'plaintext'],
							resolveSupport: { properties: ['documentation', 'detail'] },
						},
					},
					definition: { linkSupport: true },
					references: {},
					documentSymbol: { hierarchicalDocumentSymbolSupport: true },
					formatting: {},
					signatureHelp: {
						signatureInformation: {
							documentationFormat: ['markdown', 'plaintext'],
							parameterInformation: { labelOffsetSupport: true },
						},
					},
					rename: { prepareSupport: false },
				},
				workspace: {
					applyEdit: true,
					configuration: true,
					workspaceFolders: true,
					didChangeWatchedFiles: { dynamicRegistration: false },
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
		let message: { id?: unknown; method?: unknown; params?: unknown; result?: unknown; error?: unknown };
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

	/** Send a request and await its correlated response. */
	sendRequest<T = unknown>(method: string, params: unknown): Promise<T> {
		if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
			return Promise.reject(new Error('LSP websocket is not open'));
		}
		const id = this.nextId;
		this.nextId += 1;
		return new Promise<T>((resolve, reject) => {
			const timer = setTimeout(() => {
				this.pending.delete(id);
				reject(new Error(`LSP request ${method} timed out`));
			}, REQUEST_TIMEOUT_MS);
			this.pending.set(id, {
				resolve: (value) => {
					clearTimeout(timer);
					resolve(value as T);
				},
				reject: (error) => {
					clearTimeout(timer);
					reject(error);
				},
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
		this.notify('textDocument/didChange', {
			textDocument: { uri, version },
			contentChanges: changes,
		});
	}

	didSave(uri: string): void {
		if (!this.initializedFlag || !this.openDocs.has(uri)) return;
		this.notify('textDocument/didSave', { textDocument: { uri } });
	}

	didClose(uri: string): void {
		if (!this.openDocs.has(uri)) return;
		this.openDocs.delete(uri);
		this.docVersions.delete(uri);
		this.docTexts.delete(uri);
		if (this.initializedFlag) {
			this.notify('textDocument/didClose', { textDocument: { uri } });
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

const clients = new Map<string, LspClient>();

function clientKey(conn: string, languageId: string): string {
	return `${conn}\n${languageId}`;
}

/** Return the shared client for a connection+language, starting its
 * connection attempt on first use. */
export function getOrCreateLspClient(
	conn: string,
	languageId: string,
	pathHint?: string,
): LspClient {
	const key = clientKey(conn, languageId);
	let client = clients.get(key);
	if (!client) {
		client = new LspClient(conn, languageId);
		clients.set(key, client);
	}
	void client.connect(pathHint);
	return client;
}

export function findLspClient(conn: string, languageId: string): LspClient | undefined {
	return clients.get(clientKey(conn, languageId));
}

/** Visit every client of one connection (used for document-close). */
export function forEachLspClientOfConn(
	conn: string,
	visit: (client: LspClient) => void,
): void {
	for (const client of clients.values()) {
		if (client.conn === conn) visit(client);
	}
}
