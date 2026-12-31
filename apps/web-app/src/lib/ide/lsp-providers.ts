import type { languages as MonacoLanguagesNS } from 'monaco-editor';
import { connPathFromFileUri, fileUriForPath, onFileModelReleased } from './editor-models';
import {
	findAnyLspClient,
	findLspClient,
	findLspClientBySession,
	findLspClients,
	forEachLspClientOfConn,
	resolveLspClients,
	SEMANTIC_TOKEN_MODIFIERS,
	SEMANTIC_TOKEN_TYPES,
	type LspCancellationToken,
	type LspClient,
} from './lsp-client';
import { collectWorkspaceEdits, type CollectedLspEdit } from './lsp-apply-edit';
import { relPathFromWfUri, wfUriForRelPath } from './lsp-uri';
import { getLspDiagnostics, getLspStatus } from '#lib/services/lsp';
import { ide } from '#lib/stores/ide.svelte';
import type { ProblemEntry } from '#lib/ide/file-decorations';

type Monaco = typeof import('monaco-editor');
type MonacoModel = ReturnType<Monaco['editor']['createModel']>;
type MonacoPosition = { lineNumber: number; column: number };
type MarkerSeverityValue = Monaco['MarkerSeverity'][keyof Monaco['MarkerSeverity']];

/**
 * Monaco provider bridge over the pooled LSP sessions.
 *
 * Providers are registered once per Monaco runtime for the languages
 * with a built-in server entry. Every provider resolves the shared
 * [`LspClient`] for the model's connection+language and returns null /
 * empty when no client is initialized, so files without a language
 * server keep the editor's built-in behavior untouched. Document sync
 * (`didOpen`/`didChange`/`didSave`/`didClose`) is driven from the
 * editor component and the model-release registry respectively.
 */

export const LSP_SUPPORTED_LANGUAGES: ReadonlySet<string> = new Set([
	'rust',
	'go',
	'python',
	'typescript',
	'typescriptreact',
	'javascript',
	'javascriptreact',
]);

interface LspRange {
	start: { line: number; character: number };
	end: { line: number; character: number };
}

interface LspLocation {
	uri: string;
	range: LspRange;
}

interface LspLocationLink {
	targetUri: string;
	targetSelectionRange?: LspRange;
	targetRange: LspRange;
}

const registeredLanguages = new WeakMap<object, Set<string>>();
const commandRegistered = new WeakSet<object>();
let releaseHookInstalled = false;
const clientsWithHandlers = new WeakSet<LspClient>();

/**
 * Refresh invalidation channels for Monaco providers that expose an
 * `onDidChange` event (semantic tokens, inlay hints). Servers ask
 * for a refetch with `workspace/semanticTokens/refresh` /
 * `workspace/inlayHint/refresh`; firing the channel makes Monaco
 * re-query every model of the language, and each model still
 * resolves its own owning client, so results stay on the session
 * that produced them. Bursts coalesce into one firing per window.
 */
interface RefreshChannel {
	listeners: Set<(arg: void) => void>;
	timer: ReturnType<typeof setTimeout> | null;
	onDidChange: (listener: (arg: void) => void) => { dispose: () => void };
}

const refreshChannels = new WeakMap<object, Map<string, RefreshChannel>>();
const REFRESH_COALESCE_MS = 100;

function refreshChannel(monaco: Monaco, kind: string, languageId: string): RefreshChannel {
	let byKey = refreshChannels.get(monaco);
	if (!byKey) {
		byKey = new Map();
		refreshChannels.set(monaco, byKey);
	}
	const key = `${kind}:${languageId}`;
	let channel = byKey.get(key);
	if (!channel) {
		const listeners = new Set<(arg: void) => void>();
		channel = {
			listeners,
			timer: null,
			onDidChange: (listener) => {
				listeners.add(listener);
				return {
					dispose: () => {
						listeners.delete(listener);
					},
				};
			},
		};
		byKey.set(key, channel);
	}
	return channel;
}

function scheduleProviderRefresh(monaco: Monaco, kind: string, languageId: string): void {
	const channel = refreshChannel(monaco, kind, languageId);
	if (channel.timer !== null) return;
	channel.timer = setTimeout(() => {
		channel.timer = null;
		for (const listener of [...channel.listeners]) listener(undefined as void);
	}, REFRESH_COALESCE_MS);
}

export function modelLocation(model: MonacoModel): { conn: string; path: string } | null {
	return connPathFromFileUri(model.uri);
}

export function wfUriForModel(model: MonacoModel): string | null {
	const location = modelLocation(model);
	return location ? wfUriForRelPath(location.path) : null;
}

function positionParams(model: MonacoModel, position: MonacoPosition): unknown {
	return {
		textDocument: { uri: wfUriForModel(model) },
		position: { line: position.lineNumber - 1, character: position.column - 1 },
	};
}

function rangeOf(monaco: Monaco, range: LspRange): InstanceType<typeof monaco.Range> {
	return new monaco.Range(
		range.start.line + 1,
		range.start.character + 1,
		range.end.line + 1,
		range.end.character + 1,
	);
}

function toMonacoLocation(
	monaco: Monaco,
	conn: string,
	loc: LspLocation | LspLocationLink,
): MonacoLanguagesNS.Location | null {
	const isLink = 'targetUri' in loc;
	const href = isLink ? loc.targetUri : loc.uri;
	const range = isLink ? (loc.targetSelectionRange ?? loc.targetRange) : loc.range;
	const rel = relPathFromWfUri(href);
	if (rel === null) return null;
	return { uri: fileUriForPath(monaco, conn, rel), range: rangeOf(monaco, range) };
}

function toMonacoLocations(
	monaco: Monaco,
	conn: string,
	result: unknown,
): MonacoLanguagesNS.Location[] {
	if (result === null || result === undefined) return [];
	const items = (Array.isArray(result) ? result : [result]) as Array<LspLocation | LspLocationLink>;
	const locations: MonacoLanguagesNS.Location[] = [];
	for (const item of items) {
		const location = toMonacoLocation(monaco, conn, item);
		if (location) locations.push(location);
	}
	return locations;
}

function markupValue(value: unknown): { value: string } | undefined {
	if (typeof value === 'string') return { value };
	if (value !== null && typeof value === 'object') {
		const record = value as { value?: unknown; language?: unknown };
		if (typeof record.value === 'string') {
			return typeof record.language === 'string'
				? { value: ['```' + record.language, record.value, '```'].join('\n') }
				: { value: record.value };
		}
	}
	return undefined;
}

function severityToMarker(monaco: Monaco, severity: number): MarkerSeverityValue {
	const kinds = monaco.MarkerSeverity;
	if (severity === 1) return kinds.Error;
	if (severity === 2) return kinds.Warning;
	if (severity === 3) return kinds.Info;
	return kinds.Hint;
}

/** Diagnostics grouped by publishing client, so several servers
 * serving one file keep separate slices in the Problems store and
 * in Monaco markers (one marker owner per source). */
const diagSources = new Map<string, Map<string, ProblemEntry[]>>();

function diagSourceKey(client: LspClient): string {
	return client.sessionInfo()?.id ?? `${client.conn}:${client.languageId}`;
}

function applyDiagnostics(
	monaco: Monaco,
	conn: string,
	uri: string,
	diagnostics: Array<{
		severity?: number;
		message?: string;
		source?: string;
		range?: LspRange;
	}>,
	sourceKey = 'wf-lsp',
): void {
	const rel = relPathFromWfUri(uri);
	if (rel === null) return;
	const entries: ProblemEntry[] = diagnostics.map((diagnostic) => ({
		severity: diagnostic.severity ?? 1,
		message: diagnostic.message ?? '',
		source: diagnostic.source,
		line: diagnostic.range?.start.line ?? 0,
		col: diagnostic.range?.start.character ?? 0,
		endLine: diagnostic.range?.end.line ?? 0,
		endCol: diagnostic.range?.end.character ?? 0,
	}));
	const storeKey = `${conn}\n${rel}`;
	let bySource = diagSources.get(storeKey);
	if (!bySource) {
		bySource = new Map();
		diagSources.set(storeKey, bySource);
	}
	bySource.set(sourceKey, entries);
	const merged = [...bySource.values()]
		.flat()
		.sort(
			(a, b) =>
				a.line - b.line ||
				a.col - b.col ||
				a.severity - b.severity ||
				a.message.localeCompare(b.message),
		);
	ide.setProblemEntries(conn, rel, merged);
	const model = monaco.editor.getModel(fileUriForPath(monaco, conn, rel));
	if (model) {
		monaco.editor.setModelMarkers(
			model,
			`wf-lsp:${sourceKey}`,
			entries.map((entry) => ({
				severity: severityToMarker(monaco, entry.severity),
				message: entry.message,
				source: entry.source,
				startLineNumber: entry.line + 1,
				startColumn: entry.col + 1,
				endLineNumber: entry.endLine + 1,
				endColumn: entry.endCol + 1,
			})),
		);
	}
}

let lastMonaco: Monaco | null = null;
const pullTimers = new WeakMap<object, ReturnType<typeof setTimeout>>();
const tsDiagnosticsSuppressed = new WeakSet<object>();

/** Pull the full diagnostic report for one model from a client
 * whose server declared the pull model; results computed against
 * a superseded model version are dropped. */
function pullDiagnostics(monaco: Monaco, model: MonacoModel, client: LspClient): void {
	if (!client.isInitialized() || !client.hasCapability('diagnosticProvider')) return;
	const uri = wfUriForModel(model);
	if (!uri) return;
	const version = model.getVersionId();
	void client
		.sendRequest<{
			items?: Array<{ severity?: number; message?: string; source?: string; range?: LspRange }>;
		}>('textDocument/diagnostic', { textDocument: { uri } })
		.then((result) => {
			if (model.getVersionId() !== version) return;
			applyDiagnostics(monaco, client.conn, uri, result?.items ?? [], diagSourceKey(client));
		})
		.catch(() => undefined);
}

/** Debounced pull after edits settle. */
function schedulePullDiagnostics(model: MonacoModel, clients: LspClient[]): void {
	const monaco = lastMonaco;
	if (!monaco) return;
	const existing = pullTimers.get(model);
	if (existing) clearTimeout(existing);
	pullTimers.set(
		model,
		setTimeout(() => {
			pullTimers.delete(model);
			for (const client of clients) pullDiagnostics(monaco, model, client);
		}, 600),
	);
}

/** When an external LSP server serves TypeScript/JavaScript, turn
 * off the Monaco worker's own diagnostics so the two engines do
 * not report the same problems twice. Applied once per runtime on
 * the first ready TS/JS client. */
function suppressBuiltinTsDiagnostics(monaco: Monaco, client: LspClient): void {
	if (tsDiagnosticsSuppressed.has(monaco)) return;
	const languageId = client.languageId;
	const isTs = languageId.startsWith('typescript');
	const isJs = languageId.startsWith('javascript');
	if (!isTs && !isJs) return;
	try {
		const languages = monaco.languages as unknown as Record<string, unknown>;
		const ns = (isTs ? languages.typescript : languages.javascript) as
			| {
					typescriptDefaults?: { setDiagnosticsOptions?: (o: object) => void };
					javascriptDefaults?: { setDiagnosticsOptions?: (o: object) => void };
			  }
			| undefined;
		const defaults = isTs ? ns?.typescriptDefaults : ns?.javascriptDefaults;
		defaults?.setDiagnosticsOptions?.({
			noSemanticDiagnostics: true,
			noSyntaxDiagnostics: true,
			noSuggestionDiagnostics: true,
		});
		tsDiagnosticsSuppressed.add(monaco);
	} catch {
		// The builtin worker is best-effort background color only.
	}
}

/**
 * Land a server-pushed workspace edit on open models. All targets
 * must already be open (all-or-nothing): edits for closed files and
 * file operations cannot be applied through a model, so the caller
 * answers `applied: false` and the server keeps its state.
 */
function applyServerWorkspaceEdit(
	monaco: Monaco,
	conn: string,
	params: unknown,
): { applied: boolean; failureReason?: string } {
	const { edits, unsupported } = collectWorkspaceEdits(params);
	if (unsupported) {
		return {
			applied: false,
			failureReason: 'workspace edit contains operations this client cannot apply',
		};
	}
	if (edits.length === 0) return { applied: true };
	const byPath = new Map<string, CollectedLspEdit[]>();
	for (const edit of edits) {
		const group = byPath.get(edit.relPath) ?? [];
		group.push(edit);
		byPath.set(edit.relPath, group);
	}
	const targets: Array<{ rel: string; model: MonacoModel; edits: CollectedLspEdit[] }> = [];
	for (const [rel, group] of byPath) {
		const model = monaco.editor.getModel(fileUriForPath(monaco, conn, rel));
		if (!model) {
			return { applied: false, failureReason: `model not open: ${rel}` };
		}
		targets.push({ rel, model, edits: group });
	}
	for (const target of targets) {
		const descending = [...target.edits].sort(
			(a, b) =>
				b.range.start.line - a.range.start.line ||
				b.range.start.character - a.range.start.character,
		);
		target.model.applyEdits(
			descending.map((edit) => ({
				range: rangeOf(monaco, edit.range),
				text: edit.newText,
				forceMoveMarkers: false,
			})),
		);
	}
	return { applied: true };
}

function registerClientHandlers(monaco: Monaco, client: LspClient): void {
	if (clientsWithHandlers.has(client)) return;
	clientsWithHandlers.add(client);
	lastMonaco = monaco;
	void client.ready().then((ready) => {
		if (ready) suppressBuiltinTsDiagnostics(monaco, client);
	});
	client.onRequest('workspace/applyEdit', (params) =>
		applyServerWorkspaceEdit(monaco, client.conn, params),
	);
	client.onNotification('textDocument/publishDiagnostics', (params) => {
		const payload = params as {
			uri?: string;
			diagnostics?: Array<{
				severity?: number;
				message?: string;
				source?: string;
				range?: LspRange;
			}>;
		};
		if (typeof payload.uri === 'string') {
			applyDiagnostics(
				monaco,
				client.conn,
				payload.uri,
				payload.diagnostics ?? [],
				diagSourceKey(client),
			);
		}
	});
	// After a websocket reconnect the session (and its diagnostics
	// snapshot) survives server-side; pull the snapshot to fill any gap
	// the dropped push stream left behind.
	client.onReconnect(() => {
		const sessionId = client.sessionInfo()?.id;
		if (!sessionId) return;
		void getLspDiagnostics(sessionId, client.conn || undefined).then((files) => {
			for (const file of files) {
				// REST snapshot entries carry flat line/column fields,
				// unlike the pushed publishDiagnostics range shape.
				applyDiagnostics(
					monaco,
					client.conn,
					file.uri,
					file.diagnostics.map((entry) => ({
						severity: entry.severity,
						message: entry.message,
						source: entry.source,
						range: {
							start: { line: entry.line, character: entry.character },
							end: { line: entry.end_line, character: entry.end_character },
						},
					})),
					diagSourceKey(client),
				);
			}
		});
	});
	client.onNotification('workspace/semanticTokens/refresh', () => {
		scheduleProviderRefresh(monaco, 'semantic', client.languageId);
	});
	client.onNotification('workspace/inlayHint/refresh', () => {
		scheduleProviderRefresh(monaco, 'inlay', client.languageId);
	});
	client.onNotification('workspace/diagnostic/refresh', () => {
		for (const model of monaco.editor.getModels()) {
			const location = modelLocation(model);
			if (!location) continue;
			const clients = findLspClients(location.conn, model.getLanguageId(), location.path);
			if (clients.includes(client)) pullDiagnostics(monaco, model, client);
		}
	});
}

function installReleaseHook(): void {
	if (releaseHookInstalled) return;
	releaseHookInstalled = true;
	onFileModelReleased((conn, path) => {
		const uri = wfUriForRelPath(path);
		forEachLspClientOfConn(conn, (client) => client.didClose(uri));
	});
}

const discoveredLanguages = new Set<string>();
const statusLanguagePromises = new Map<string, Promise<ReadonlySet<string> | null>>();

/** Languages the backend's effective server table declares, fetched
 * once per connection. Custom servers' languages join the
 * built-in supported set instead of editing it in two places. */
function fetchStatusLanguages(conn: string): Promise<ReadonlySet<string> | null> {
	let pending = statusLanguagePromises.get(conn);
	if (!pending) {
		pending = getLspStatus(conn || undefined)
			.then((status) => {
				if (!status) return null;
				const ids = new Set<string>();
				for (const probe of status.servers) {
					for (const id of probe.language_ids ?? []) {
						ids.add(id);
						discoveredLanguages.add(id);
					}
				}
				return ids;
			})
			.catch(() => null);
		statusLanguagePromises.set(conn, pending);
	}
	return pending;
}

/**
 * Start (or reuse) the language client for a model and sync the model
 * as open once the handshake completes. Safe to call on every attach:
 * provider registration and `didOpen` resync are deduplicated.
 */
export function ensureLspForModel(monaco: Monaco, model: MonacoModel): void {
	const location = modelLocation(model);
	if (!location) return;
	const languageId = model.getLanguageId();
	if (!LSP_SUPPORTED_LANGUAGES.has(languageId) && !discoveredLanguages.has(languageId)) {
		void fetchStatusLanguages(location.conn).then((ids) => {
			if (ids?.has(languageId)) ensureLspForModel(monaco, model);
		});
		return;
	}
	registerMonacoLspProviders(monaco);
	void fetchStatusLanguages(location.conn).then((ids) => {
		if (ids) registerMonacoLspProviders(monaco, ids);
	});
	installReleaseHook();
	const uri = wfUriForRelPath(location.path);
	// The backend resolves the pooled session roots from this
	// file's path, so nested projects land on their own server
	// instances and multi-server files get one client per server;
	// clients bound to those sessions are reused across files.
	lastMonaco = monaco;
	void resolveLspClients(location.conn, languageId, location.path).then((clients) => {
		if (!clients || clients.length === 0) return;
		for (const client of clients) registerClientHandlers(monaco, client);
		void Promise.all(clients.map((client) => client.ready())).then((readyFlags) => {
			// The model may have been released while connecting; only sync
			// still-open documents (didOpen on a closed model would make
			// the server track a phantom buffer).
			const stillOpen = modelLocation(model);
			if (!stillOpen || stillOpen.path !== location.path || stillOpen.conn !== location.conn) {
				return;
			}
			clients.forEach((client, index) => {
				if (!readyFlags[index]) return;
				client.didOpen(uri, languageId, model.getValue());
				pullDiagnostics(monaco, model, client);
			});
		});
	});
}

/** Re-run session resolution for one already-open model (for
 * example after a trust approval unblocked its language server).
 * Resolves through the most recent Monaco runtime. */
export function retryLspForPath(conn: string, languageId: string, path: string): void {
	if (!lastMonaco) return;
	for (const model of lastMonaco.editor.getModels()) {
		if (model.getLanguageId() !== languageId) continue;
		const location = modelLocation(model);
		if (location && location.conn === conn && location.path === path) {
			ensureLspForModel(lastMonaco, model);
			return;
		}
	}
}

/** Forward one Monaco content change to every language server
 * serving the model, and schedule a debounced diagnostic pull for
 * pull-model servers. */
export function lspModelChanged(
	model: MonacoModel,
	changes: ReadonlyArray<{
		range?: {
			startLineNumber: number;
			startColumn: number;
			endLineNumber: number;
			endColumn: number;
		};
		text: string;
	}>,
	fullText: string,
): void {
	const location = modelLocation(model);
	const uri = wfUriForModel(model);
	if (!location || !uri) return;
	const clients = findLspClients(location.conn, model.getLanguageId(), location.path).filter(
		(client) => client.isInitialized(),
	);
	if (clients.length === 0) return;
	const mapped = changes.map((change) =>
		change.range
			? {
					range: {
						start: {
							line: change.range.startLineNumber - 1,
							character: change.range.startColumn - 1,
						},
						end: {
							line: change.range.endLineNumber - 1,
							character: change.range.endColumn - 1,
						},
					},
					text: change.text,
				}
			: { text: change.text },
	);
	for (const client of clients) client.didChange(uri, mapped, fullText);
	schedulePullDiagnostics(model, clients);
}

/** Notify every language server serving the model that it was
 * saved to disk (call only after the write completed), then pull
 * fresh diagnostics from pull-model servers. */
export function lspModelSaved(model: MonacoModel): void {
	const location = modelLocation(model);
	const uri = wfUriForModel(model);
	if (!location || !uri) return;
	const clients = findLspClients(location.conn, model.getLanguageId(), location.path);
	for (const client of clients) {
		if (!client.isInitialized() || !client.hasDocument(uri)) continue;
		client.didSave(uri);
		if (lastMonaco) pullDiagnostics(lastMonaco, model, client);
	}
}

/** Notify the servers serving one saved path (saves that bypass
 * the editor component, e.g. toolbar or shortcut saves). Call
 * only after the write completed successfully. */
export function lspSavedForPath(conn: string, path: string): void {
	const uri = wfUriForRelPath(path);
	forEachLspClientOfConn(conn, (client) => {
		if (client.isInitialized() && client.hasDocument(uri)) client.didSave(uri);
	});
}

export interface LspSymbolHit {
	name: string;
	path: string;
	line: number;
	column: number;
	kind: string;
}

const LSP_SYMBOL_KIND_NAMES: readonly string[] = [
	'file',
	'module',
	'namespace',
	'package',
	'class',
	'method',
	'property',
	'field',
	'constructor',
	'enum',
	'interface',
	'function',
	'variable',
	'constant',
	'string',
	'number',
	'boolean',
	'array',
	'object',
	'key',
	'null',
	'enumMember',
	'struct',
	'event',
	'operator',
	'typeParameter',
];

function lspSymbolKindName(kind: number | undefined): string {
	if (kind === undefined || kind < 1 || kind > LSP_SYMBOL_KIND_NAMES.length) return 'function';
	return LSP_SYMBOL_KIND_NAMES[kind - 1];
}

/** Document symbols for one workspace file from its preferred
 * server, flattened with depth. Null when no server answers, so
 * callers can fall back to local extraction. */
export async function fetchLspDocumentSymbols(
	conn: string,
	path: string,
	languageId: string,
): Promise<Array<{
	name: string;
	line: number;
	endLine: number;
	depth: number;
	kind: string;
}> | null> {
	const client = findLspClient(conn, languageId, path);
	if (!client?.isInitialized() || !client.hasCapability('documentSymbolProvider')) return null;
	const result = (await client
		.sendRequest('textDocument/documentSymbol', {
			textDocument: { uri: wfUriForRelPath(path) },
		})
		.catch(() => null)) as unknown[] | null;
	if (!result || result.length === 0) return null;
	type RawSymbol = {
		name: string;
		kind?: number;
		range?: LspRange;
		selectionRange?: LspRange;
		location?: LspLocation;
		children?: RawSymbol[];
	};
	const out: Array<{ name: string; line: number; endLine: number; depth: number; kind: string }> =
		[];
	const walk = (symbol: RawSymbol, depth: number): void => {
		const range = symbol.range ?? symbol.selectionRange ?? symbol.location?.range;
		out.push({
			name: symbol.name,
			line: (range?.start.line ?? 0) + 1,
			endLine: (range?.end.line ?? range?.start.line ?? 0) + 1,
			depth,
			kind: lspSymbolKindName(symbol.kind),
		});
		for (const child of symbol.children ?? []) walk(child, depth + 1);
	};
	for (const symbol of result as RawSymbol[]) walk(symbol, 0);
	return out;
}

/** Workspace-wide symbol search against any initialized client
 * for the connection that declared the capability. */
export async function searchWorkspaceSymbols(
	conn: string,
	languageId: string,
	query: string,
): Promise<LspSymbolHit[]> {
	const client = findAnyLspClient(conn, languageId);
	if (!client || !client.hasCapability('workspaceSymbolProvider')) return [];
	const result = (await client
		.sendRequest('workspace/symbol', { query })
		.catch(() => null)) as Array<{
		name?: string;
		kind?: number;
		location?: LspLocation;
	}> | null;
	if (!result) return [];
	const hits: LspSymbolHit[] = [];
	for (const item of result) {
		const location = item.location;
		if (!location || typeof item.name !== 'string') continue;
		const rel = relPathFromWfUri(location.uri);
		if (rel === null) continue;
		hits.push({
			name: item.name,
			path: rel,
			line: location.range.start.line + 1,
			column: location.range.start.character + 1,
			kind: lspSymbolKindName(item.kind),
		});
	}
	return hits;
}

function clientFor(model: MonacoModel): LspClient | null {
	const location = modelLocation(model);
	if (!location) return null;
	const client = findLspClient(location.conn, model.getLanguageId(), location.path);
	return client && client.isInitialized() ? client : null;
}

const COMPLETION_KIND_MAP: Record<number, MonacoLanguagesNS.CompletionItemKind> = {};

function completionKind(
	monaco: Monaco,
	lspKind: number | undefined,
): MonacoLanguagesNS.CompletionItemKind {
	if (COMPLETION_KIND_MAP[1] === undefined) {
		const kinds = monaco.languages.CompletionItemKind;
		const table: Record<number, MonacoLanguagesNS.CompletionItemKind> = {
			1: kinds.Text,
			2: kinds.Method,
			3: kinds.Function,
			4: kinds.Constructor,
			5: kinds.Field,
			6: kinds.Variable,
			7: kinds.Class,
			8: kinds.Interface,
			9: kinds.Module,
			10: kinds.Property,
			11: kinds.Unit,
			12: kinds.Value,
			13: kinds.Enum,
			14: kinds.Keyword,
			15: kinds.Snippet,
			16: kinds.Color,
			17: kinds.File,
			18: kinds.Reference,
			19: kinds.Folder,
			20: kinds.EnumMember,
			21: kinds.Constant,
			22: kinds.Struct,
			23: kinds.Event,
			24: kinds.Operator,
			25: kinds.TypeParameter,
		};
		Object.assign(COMPLETION_KIND_MAP, table);
	}
	return (
		(lspKind !== undefined && COMPLETION_KIND_MAP[lspKind]) ||
		monaco.languages.CompletionItemKind.Text
	);
}

function symbolKind(monaco: Monaco, lspKind: number | undefined): MonacoLanguagesNS.SymbolKind {
	// Monaco SymbolKind values are the LSP values shifted by one
	// (LSP File=1..TypeParameter=26, Monaco File=0..TypeParameter=25).
	if (lspKind === undefined || lspKind < 1 || lspKind > 26) {
		return monaco.languages.SymbolKind.Variable;
	}
	return (lspKind - 1) as MonacoLanguagesNS.SymbolKind;
}

function workspaceEditToMonaco(
	monaco: Monaco,
	conn: string,
	edit: unknown,
): MonacoLanguagesNS.WorkspaceEdit {
	const edits: MonacoLanguagesNS.WorkspaceEdit['edits'] = [];
	const push = (uri: string, textEdit: { range: LspRange; newText: string }) => {
		const rel = relPathFromWfUri(uri);
		if (rel === null) return;
		edits.push({
			resource: fileUriForPath(monaco, conn, rel),
			textEdit: { range: rangeOf(monaco, textEdit.range), text: textEdit.newText },
			versionId: undefined,
		});
	};
	const payload = edit as {
		changes?: Record<string, Array<{ range: LspRange; newText: string }>>;
		documentChanges?: Array<{
			textDocument: { uri: string };
			edits: Array<{ range: LspRange; newText: string }>;
		}>;
	} | null;
	if (payload?.changes) {
		for (const [uri, list] of Object.entries(payload.changes)) {
			for (const textEdit of list) push(uri, textEdit);
		}
	}
	if (payload?.documentChanges) {
		for (const change of payload.documentChanges) {
			for (const textEdit of change.edits) push(change.textDocument.uri, textEdit);
		}
	}
	return { edits };
}

interface RawCompletionItem {
	label: string | { label: string };
	kind?: number;
	detail?: string;
	documentation?: unknown;
	insertText?: string;
	insertTextFormat?: number;
	textEdit?: { newText: string };
	filterText?: string;
	sortText?: string;
}

/** Register Monaco language providers backed by the LSP clients
 * for every language not yet registered on this Monaco runtime.
 * The built-in supported set is the default; languages reported
 * by backend probes can be registered additionally. */
export function registerMonacoLspProviders(
	monaco: Monaco,
	languages: Iterable<string> = LSP_SUPPORTED_LANGUAGES,
): void {
	let registered = registeredLanguages.get(monaco);
	if (!registered) {
		registered = new Set();
		registeredLanguages.set(monaco, registered);
	}
	const pending = [...languages].filter((id) => !registered.has(id));
	for (const id of pending) registered.add(id);
	if (pending.length === 0) return;

	const rawCompletionItems = new WeakMap<object, RawCompletionItem>();
	const rawCodeActions = new WeakMap<object, unknown>();
	// Owning client per produced item/action, so resolve round-trips
	// stay on the session that produced them in multi-server files.
	const completionClients = new WeakMap<object, LspClient>();
	const codeActionClients = new WeakMap<object, LspClient>();

	// Server commands inside code actions execute through one Monaco
	// command: the action carries the LSP command as its argument and
	// the handler forwards `workspace/executeCommand` to the owning
	// client, landing any returned edit on open models.
	if (!commandRegistered.has(monaco)) {
		commandRegistered.add(monaco);
		monaco.editor.registerCommand('wf-lsp.executeCommand', (_accessor, payload: unknown) => {
			const data = payload as {
				conn?: string;
				languageId?: string;
				path?: string;
				sessionId?: string;
				command?: { title: string; command: string; arguments?: unknown[] };
			} | null;
			if (!data?.conn || !data.languageId || !data.path || !data.command) return;
			const client =
				(data.sessionId ? findLspClientBySession(data.sessionId) : undefined) ??
				findLspClient(data.conn, data.languageId, data.path);
			if (!client) return;
			if (!client.allowsCommand(data.command.command)) return;
			void client
				.sendRequest('workspace/executeCommand', data.command)
				.then((result) => {
					if (result !== null && typeof result === 'object') {
						applyServerWorkspaceEdit(monaco, data.conn as string, result);
					}
				})
				.catch(() => undefined);
		});
	}

	for (const languageId of pending) {
		monaco.languages.registerHoverProvider(languageId, {
			async provideHover(model, position, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('hoverProvider')) return null;
				const result = (await client
					.sendRequest('textDocument/hover', positionParams(model, position), token)
					.catch(() => null)) as { contents?: unknown; range?: LspRange } | null;
				if (!result) return null;
				const contents = result.contents;
				const parts: string[] = [];
				const collect = (entry: unknown) => {
					const markup = markupValue(entry);
					if (markup) parts.push(markup.value);
				};
				if (Array.isArray(contents)) contents.forEach(collect);
				else collect(contents);
				if (parts.length === 0) return null;
				return {
					contents: parts.map((value) => ({ value })),
					range: result.range ? rangeOf(monaco, result.range) : undefined,
				};
			},
		});

		monaco.languages.registerCompletionItemProvider(languageId, {
			triggerCharacters: ['.'],
			async provideCompletionItems(model, position, _context, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('completionProvider')) return { suggestions: [] };
				const result = (await client
					.sendRequest('textDocument/completion', positionParams(model, position), token)
					.catch(() => null)) as
					RawCompletionItem[] | { isIncomplete?: boolean; items: RawCompletionItem[] } | null;
				if (!result) return { suggestions: [] };
				const items = Array.isArray(result) ? result : result.items;
				const word = model.getWordUntilPosition(position);
				const wordRange = new monaco.Range(
					position.lineNumber,
					word.startColumn,
					position.lineNumber,
					word.endColumn,
				);
				const suggestions = items.map((item) => {
					const labelText = typeof item.label === 'string' ? item.label : item.label.label;
					const suggestion: MonacoLanguagesNS.CompletionItem = {
						label: labelText,
						kind: completionKind(monaco, item.kind),
						detail: item.detail,
						documentation: markupValue(item.documentation),
						insertText: item.textEdit?.newText ?? item.insertText ?? labelText,
						insertTextRules:
							item.insertTextFormat === 2
								? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
								: undefined,
						filterText: item.filterText ?? labelText,
						sortText: item.sortText,
						range: { insert: wordRange, replace: wordRange },
					};
					rawCompletionItems.set(suggestion, item);
					completionClients.set(suggestion, client);
					return suggestion;
				});
				return { suggestions, incomplete: Array.isArray(result) ? false : result.isIncomplete };
			},
			async resolveCompletionItem(item) {
				const raw = rawCompletionItems.get(item);
				const client = completionClients.get(item);
				if (!raw || !client) return item;
				const resolved = (await client
					.sendRequest('completionItem/resolve', raw)
					.catch(() => null)) as RawCompletionItem | null;
				if (!resolved) return item;
				item.documentation = markupValue(resolved.documentation) ?? item.documentation;
				if (resolved.detail !== undefined) item.detail = resolved.detail;
				return item;
			},
		});

		monaco.languages.registerDefinitionProvider(languageId, {
			async provideDefinition(model, position, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('definitionProvider')) return null;
				const result = await client
					.sendRequest('textDocument/definition', positionParams(model, position), token)
					.catch(() => null);
				return toMonacoLocations(monaco, location.conn, result);
			},
		});

		monaco.languages.registerDeclarationProvider(languageId, {
			async provideDeclaration(model, position, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('declarationProvider')) return null;
				const result = await client
					.sendRequest('textDocument/declaration', positionParams(model, position), token)
					.catch(() => null);
				return toMonacoLocations(monaco, location.conn, result);
			},
		});

		monaco.languages.registerImplementationProvider(languageId, {
			async provideImplementation(model, position, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('implementationProvider')) return null;
				const result = await client
					.sendRequest('textDocument/implementation', positionParams(model, position), token)
					.catch(() => null);
				return toMonacoLocations(monaco, location.conn, result);
			},
		});

		monaco.languages.registerTypeDefinitionProvider(languageId, {
			async provideTypeDefinition(model, position, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('typeDefinitionProvider')) return null;
				const result = await client
					.sendRequest('textDocument/typeDefinition', positionParams(model, position), token)
					.catch(() => null);
				return toMonacoLocations(monaco, location.conn, result);
			},
		});

		monaco.languages.registerReferenceProvider(languageId, {
			async provideReferences(model, position, context, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('referencesProvider')) return null;
				const result = await client
					.sendRequest(
						'textDocument/references',
						{
							...(positionParams(model, position) as object),
							context: { includeDeclaration: context.includeDeclaration },
						},
						token,
					)
					.catch(() => null);
				return toMonacoLocations(monaco, location.conn, result);
			},
		});

		monaco.languages.registerDocumentSymbolProvider(languageId, {
			async provideDocumentSymbols(model, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('documentSymbolProvider')) return null;
				const result = (await client
					.sendRequest(
						'textDocument/documentSymbol',
						{
							textDocument: { uri: wfUriForModel(model) },
						},
						token,
					)
					.catch(() => null)) as unknown[] | null;
				if (!result || result.length === 0) return null;
				type RawSymbol = {
					name: string;
					detail?: string;
					kind?: number;
					range?: LspRange;
					selectionRange?: LspRange;
					location?: LspLocation;
					containerName?: string;
					children?: RawSymbol[];
				};
				const first = result[0] as RawSymbol;
				if (first.range && first.selectionRange) {
					const convert = (symbol: RawSymbol): MonacoLanguagesNS.DocumentSymbol => ({
						name: symbol.name,
						detail: symbol.detail ?? '',
						kind: symbolKind(monaco, symbol.kind),
						tags: [],
						range: rangeOf(monaco, symbol.range as LspRange),
						selectionRange: rangeOf(monaco, symbol.selectionRange as LspRange),
						children: (symbol.children ?? []).map(convert),
					});
					return (result as RawSymbol[]).map(convert);
				}
				// Flat SymbolInformation results map onto DocumentSymbol
				// with the location range serving as both ranges (Monaco
				// 0.52 types only accept DocumentSymbol[] here).
				const symbols: MonacoLanguagesNS.DocumentSymbol[] = [];
				for (const raw of result as RawSymbol[]) {
					if (!raw.location) continue;
					const converted = toMonacoLocation(monaco, location.conn, raw.location);
					if (!converted) continue;
					symbols.push({
						name: raw.name,
						detail: raw.containerName ?? '',
						kind: symbolKind(monaco, raw.kind),
						tags: [],
						range: converted.range,
						selectionRange: converted.range,
						children: [],
					});
				}
				return symbols;
			},
		});

		monaco.languages.registerDocumentFormattingEditProvider(languageId, {
			async provideDocumentFormattingEdits(model, _formattingOptions, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('documentFormattingProvider')) return null;
				const options = model.getOptions();
				const result = (await client
					.sendRequest(
						'textDocument/formatting',
						{
							textDocument: { uri: wfUriForModel(model) },
							options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces },
						},
						token,
					)
					.catch(() => null)) as Array<{ range: LspRange; newText: string }> | null;
				if (!result) return null;
				return result.map((edit) => ({
					range: rangeOf(monaco, edit.range),
					text: edit.newText,
				}));
			},
		});

		monaco.languages.registerRenameProvider(languageId, {
			async provideRenameEdits(model, position, newName, token) {
				const client = clientFor(model);
				const location = modelLocation(model);
				if (!client || !location || !client.hasCapability('renameProvider')) return null;
				const result = await client
					.sendRequest(
						'textDocument/rename',
						{
							...(positionParams(model, position) as object),
							newName,
						},
						token,
					)
					.catch(() => null);
				if (!result) return null;
				return workspaceEditToMonaco(monaco, location.conn, result);
			},
			async resolveRenameLocation(model, position, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('renameProvider')) return null;
				const result = (await client
					.sendRequest('textDocument/prepareRename', positionParams(model, position), token)
					.catch(() => null)) as LspRange | { range?: LspRange } | null;
				const range = result && 'start' in result ? result : result?.range;
				if (!range) return null;
				const word = model.getWordAtPosition(position);
				const text = word
					? model.getValueInRange(
							new monaco.Range(
								position.lineNumber,
								word.startColumn,
								position.lineNumber,
								word.endColumn,
							),
						)
					: '';
				return { range: rangeOf(monaco, range), text };
			},
		});

		monaco.languages.registerSignatureHelpProvider(languageId, {
			signatureHelpTriggerCharacters: ['(', ','],
			signatureHelpRetriggerCharacters: ['(', ','],
			async provideSignatureHelp(model, position, token, _context) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('signatureHelpProvider')) return null;
				const result = (await client
					.sendRequest('textDocument/signatureHelp', positionParams(model, position), token)
					.catch(() => null)) as {
					signatures?: Array<{
						label: string | Array<{ label: string }>;
						documentation?: unknown;
						parameters?: Array<{ label: string | [number, number]; documentation?: unknown }>;
					}>;
					activeSignature?: number;
					activeParameter?: number;
				} | null;
				if (!result || !result.signatures || result.signatures.length === 0) return null;
				const labelText = (label: string | Array<{ label: string }>): string =>
					typeof label === 'string' ? label : label.map((part) => part.label).join('');
				return {
					value: {
						signatures: result.signatures.map((signature) => ({
							label: labelText(signature.label),
							documentation: markupValue(signature.documentation),
							parameters: (signature.parameters ?? []).map((parameter) => ({
								label:
									typeof parameter.label === 'string'
										? parameter.label
										: labelText(signature.label).slice(parameter.label[0], parameter.label[1]),
								documentation: markupValue(parameter.documentation),
							})),
						})),
						activeSignature: result.activeSignature ?? 0,
						activeParameter: result.activeParameter ?? 0,
					},
					dispose() {},
				};
			},
		});

		const toLspRange = (range: {
			startLineNumber: number;
			startColumn: number;
			endLineNumber: number;
			endColumn: number;
		}): LspRange => ({
			start: { line: range.startLineNumber - 1, character: range.startColumn - 1 },
			end: { line: range.endLineNumber - 1, character: range.endColumn - 1 },
		});

		const toMonacoAction = (
			model: MonacoModel,
			location: { conn: string; path: string },
			raw: unknown,
			ownerClient?: LspClient,
		): MonacoLanguagesNS.CodeAction | null => {
			if (raw === null || typeof raw !== 'object') return null;
			const item = raw as {
				title?: string;
				kind?: string;
				edit?: unknown;
				command?: { title: string; command: string; arguments?: unknown[] };
				isPreferred?: boolean;
				disabled?: { reason?: string };
			};
			const title = item.title ?? (item.command ? item.command.title : undefined);
			if (!title) return null;
			const action: MonacoLanguagesNS.CodeAction = {
				title,
				kind: item.kind,
				isPreferred: item.isPreferred,
				disabled: item.disabled?.reason,
				edit: item.edit ? workspaceEditToMonaco(monaco, location.conn, item.edit) : undefined,
				command: item.command
					? {
							id: 'wf-lsp.executeCommand',
							title: item.command.title,
							arguments: [
								{
									conn: location.conn,
									languageId: model.getLanguageId(),
									path: location.path,
									sessionId: ownerClient?.sessionInfo()?.id,
									command: item.command,
								},
							],
						}
					: undefined,
			};
			rawCodeActions.set(action, raw);
			if (ownerClient) codeActionClients.set(action, ownerClient);
			return action;
		};

		monaco.languages.registerCodeActionProvider(
			languageId,
			{
				async provideCodeActions(model, range, context, token) {
					const client = clientFor(model);
					const location = modelLocation(model);
					if (!client || !location || !client.hasCapability('codeActionProvider'))
						return { actions: [], dispose() {} };
					const severityToLsp = (severity: number): number => {
						// Monaco MarkerSeverity: Hint 1, Info 2, Warning 4, Error 8.
						if (severity === 8) return 1;
						if (severity === 4) return 2;
						if (severity === 2) return 3;
						return 4;
					};
					const result = (await client
						.sendRequest(
							'textDocument/codeAction',
							{
								textDocument: { uri: wfUriForModel(model) },
								range: toLspRange(range),
								context: {
									diagnostics: context.markers.map((marker) => ({
										range: {
											start: {
												line: marker.startLineNumber - 1,
												character: marker.startColumn - 1,
											},
											end: {
												line: marker.endLineNumber - 1,
												character: marker.endColumn - 1,
											},
										},
										severity: severityToLsp(marker.severity),
										message: marker.message,
										source: marker.source,
									})),
									...(context.only ? { only: context.only } : {}),
									triggerKind: 1,
								},
							},
							token,
						)
						.catch(() => null)) as unknown[] | null;
					if (!result) return { actions: [], dispose() {} };
					const actions = result
						.map((raw) => toMonacoAction(model, location, raw, client))
						.filter((a): a is MonacoLanguagesNS.CodeAction => a !== null);
					return { actions, dispose() {} };
				},
				async resolveCodeAction(action) {
					const raw = rawCodeActions.get(action);
					const client = codeActionClients.get(action);
					if (!raw || !client) return action;
					const model = monaco.editor
						.getModels()
						.find((candidate) =>
							findLspClients(
								modelLocation(candidate)?.conn ?? '',
								candidate.getLanguageId(),
								modelLocation(candidate)?.path,
							).includes(client),
						);
					const location = model ? modelLocation(model) : null;
					if (!model || !location) return action;
					const resolved = (await client
						.sendRequest('codeAction/resolve', raw)
						.catch(() => null)) as unknown;
					return toMonacoAction(model, location, resolved, client) ?? action;
				},
			},
			{
				providedCodeActionKinds: [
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
		);

		monaco.languages.registerDocumentRangeFormattingEditProvider(languageId, {
			async provideDocumentRangeFormattingEdits(model, range, _options, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('documentRangeFormattingProvider')) return null;
				const options = model.getOptions();
				const result = (await client
					.sendRequest(
						'textDocument/rangeFormatting',
						{
							textDocument: { uri: wfUriForModel(model) },
							range: toLspRange(range),
							options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces },
						},
						token,
					)
					.catch(() => null)) as Array<{ range: LspRange; newText: string }> | null;
				if (!result) return null;
				return result.map((edit) => ({
					range: rangeOf(monaco, edit.range),
					text: edit.newText,
				}));
			},
		});

		monaco.languages.registerOnTypeFormattingEditProvider(languageId, {
			autoFormatTriggerCharacters: ['\n'],
			async provideOnTypeFormattingEdits(model, position, ch, _options, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('documentOnTypeFormattingProvider')) return null;
				const options = model.getOptions();
				const result = (await client
					.sendRequest(
						'textDocument/onTypeFormatting',
						{
							textDocument: { uri: wfUriForModel(model) },
							position: { line: position.lineNumber - 1, character: position.column - 1 },
							ch,
							options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces },
						},
						token,
					)
					.catch(() => null)) as Array<{ range: LspRange; newText: string }> | null;
				if (!result) return null;
				return result.map((edit) => ({
					range: rangeOf(monaco, edit.range),
					text: edit.newText,
				}));
			},
		});

		monaco.languages.registerFoldingRangeProvider(languageId, {
			async provideFoldingRanges(model, _context, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('foldingRangeProvider')) return [];
				const result = (await client
					.sendRequest(
						'textDocument/foldingRange',
						{ textDocument: { uri: wfUriForModel(model) } },
						token,
					)
					.catch(() => null)) as Array<{
					startLine: number;
					endLine: number;
					kind?: number;
				}> | null;
				if (!result) return [];
				const kinds = monaco.languages.FoldingRangeKind;
				return result.map((fold) => ({
					start: fold.startLine + 1,
					end: fold.endLine + 1,
					kind:
						fold.kind === 1
							? kinds.Comment
							: fold.kind === 2
								? kinds.Imports
								: fold.kind === 3
									? kinds.Region
									: undefined,
				}));
			},
		});

		monaco.languages.registerSelectionRangeProvider(languageId, {
			async provideSelectionRanges(model, positions, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('selectionRangeProvider')) return [];
				const result = (await client
					.sendRequest(
						'textDocument/selectionRange',
						{
							textDocument: { uri: wfUriForModel(model) },
							positions: positions.map((position) => ({
								line: position.lineNumber - 1,
								character: position.column - 1,
							})),
						},
						token,
					)
					.catch(() => null)) as Array<{ range: LspRange; parent?: unknown }> | null;
				if (!result) return [];
				// Monaco expects the expanding chain as a flat array
				// per position (smallest first), not LSP nesting.
				type RawSelectionRange = { range: LspRange; parent?: RawSelectionRange };
				const chain = (node: RawSelectionRange): MonacoLanguagesNS.SelectionRange[] => [
					{ range: rangeOf(monaco, node.range) },
					...(node.parent ? chain(node.parent) : []),
				];
				return result.map((range) => chain(range as RawSelectionRange));
			},
		});

		monaco.languages.registerLinkedEditingRangeProvider(languageId, {
			async provideLinkedEditingRanges(model, position, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('linkedEditingRangeProvider')) return null;
				const result = (await client
					.sendRequest('textDocument/linkedEditingRange', positionParams(model, position), token)
					.catch(() => null)) as { ranges?: LspRange[]; wordPattern?: string } | null;
				if (!result?.ranges) return null;
				let wordPattern: RegExp | undefined;
				if (result.wordPattern) {
					try {
						wordPattern = new RegExp(result.wordPattern);
					} catch {
						wordPattern = undefined;
					}
				}
				return {
					ranges: result.ranges.map((range) => rangeOf(monaco, range)),
					wordPattern,
				};
			},
		});

		const fetchSemanticTokens = async (
			model: MonacoModel,
			method: string,
			extra: Record<string, unknown>,
			token?: LspCancellationToken | null,
		): Promise<{ data: Uint32Array } | null> => {
			const client = clientFor(model);
			if (!client || !client.hasCapability('semanticTokensProvider')) return null;
			const result = (await client
				.sendRequest(
					method,
					{
						textDocument: { uri: wfUriForModel(model) },
						...extra,
					},
					token,
				)
				.catch(() => null)) as { data?: number[] } | null;
			if (!result || !Array.isArray(result.data) || result.data.length === 0) return null;
			return { data: new Uint32Array(result.data) };
		};

		monaco.languages.registerDocumentSemanticTokensProvider(languageId, {
			onDidChange: refreshChannel(monaco, 'semantic', languageId).onDidChange,
			getLegend() {
				return {
					tokenTypes: [...SEMANTIC_TOKEN_TYPES],
					tokenModifiers: [...SEMANTIC_TOKEN_MODIFIERS],
				};
			},
			async provideDocumentSemanticTokens(model, _lastResult, token) {
				return fetchSemanticTokens(model, 'textDocument/semanticTokens/full', {}, token);
			},
			releaseDocumentSemanticTokens() {},
		});

		// The range provider has no change event in Monaco 0.52; the
		// full provider's event above drives re-tokenization, which
		// re-queries ranges through this provider.
		monaco.languages.registerDocumentRangeSemanticTokensProvider(languageId, {
			getLegend() {
				return {
					tokenTypes: [...SEMANTIC_TOKEN_TYPES],
					tokenModifiers: [...SEMANTIC_TOKEN_MODIFIERS],
				};
			},
			async provideDocumentRangeSemanticTokens(model, range, token) {
				return fetchSemanticTokens(
					model,
					'textDocument/semanticTokens/range',
					{
						range: toLspRange(range),
					},
					token,
				);
			},
		});

		monaco.languages.registerInlayHintsProvider(languageId, {
			onDidChangeInlayHints: refreshChannel(monaco, 'inlay', languageId).onDidChange,
			async provideInlayHints(model, range, token) {
				const client = clientFor(model);
				if (!client || !client.hasCapability('inlayHintProvider'))
					return { hints: [], dispose() {} };
				const result = (await client
					.sendRequest(
						'textDocument/inlayHint',
						{
							textDocument: { uri: wfUriForModel(model) },
							range: toLspRange(range),
						},
						token,
					)
					.catch(() => null)) as Array<{
					position: { line: number; character: number };
					label: string | Array<{ label: string }>;
					kind?: number;
					paddingLeft?: boolean;
					paddingRight?: boolean;
				}> | null;
				if (!result) return { hints: [], dispose() {} };
				const kinds = monaco.languages.InlayHintKind;
				return {
					hints: result.map((hint) => ({
						position: {
							lineNumber: hint.position.line + 1,
							column: hint.position.character + 1,
						},
						label:
							typeof hint.label === 'string'
								? hint.label
								: hint.label.map((part) => ({ label: part.label })),
						kind: hint.kind === 2 ? kinds.Parameter : hint.kind === 1 ? kinds.Type : undefined,
						paddingLeft: hint.paddingLeft,
						paddingRight: hint.paddingRight,
					})),
					dispose() {},
				};
			},
		});
	}
}
