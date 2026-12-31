import type { languages as MonacoLanguagesNS } from 'monaco-editor';
import { connPathFromFileUri, fileUriForPath, onFileModelReleased } from './editor-models';
import {
	findAnyLspClient,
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
import {
	applySemanticTokenEdits,
	documentHighlightKind,
	foldingKindFor,
	lspDiagnosticCode,
	lspDiagnosticTags,
	sameFileDefinitionRange,
	type LspRange,
} from './lsp-convert';
import { relPathFromWfUri, wfUriForRelPath } from './lsp-uri';
import { getLspDiagnostics, getLspStatus } from '#lib/services/lsp';
import { ide } from '#lib/stores/ide.svelte';
import { toasts } from '#lib/stores/toast.svelte';
import type { ProblemEntry } from '#lib/ide/file-decorations';

type Monaco = typeof import('monaco-editor');
type MonacoModel = ReturnType<Monaco['editor']['createModel']>;
type MonacoPosition = { lineNumber: number; column: number };
type MarkerSeverityValue = Monaco['MarkerSeverity'][keyof Monaco['MarkerSeverity']];
type MarkerTagValue = Monaco['MarkerTag'][keyof Monaco['MarkerTag']];

/**
 * Monaco provider bridge over the pooled LSP sessions.
 *
 * Providers are registered once per Monaco runtime for the languages
 * with a built-in server entry. Every provider resolves the shared
 * [`LspClient`]s for the model's connection+language and returns null /
 * empty when no client is initialized, so files without a language
 * server keep the editor's built-in behavior untouched. Document sync
 * (`didOpen`/`didChange`/`didSave`/`didClose`) is driven from the
 * editor component and the model-release registry respectively.
 *
 * Multi-server files (for example a linter stacked on a language
 * server) follow one strategy: navigation, signature help and document
 * symbols take the first non-empty answer; hover, completion, code
 * actions and inlay hints merge every server; formatting, semantic
 * tokens, folding, selection ranges, highlights, links, lenses and
 * colors use the first server that returns content.
 */

export const LSP_SUPPORTED_LANGUAGES: ReadonlySet<string> = new Set([
	'rust',
	'go',
	'python',
	'typescript',
	'typescriptreact',
	'javascript',
	'javascriptreact',
	'vue',
]);

interface LspLocation {
	uri: string;
	range: LspRange;
}

interface LspLocationLink {
	targetUri: string;
	targetSelectionRange?: LspRange;
	targetRange: LspRange;
}

interface LspCommand {
	title: string;
	command: string;
	arguments?: unknown[];
}

interface DiagnosticLike {
	severity?: number;
	message?: string;
	source?: string;
	code?: unknown;
	tags?: unknown;
	range?: LspRange;
}

const registeredLanguages = new WeakMap<object, Set<string>>();
const commandRegistered = new WeakSet<object>();
const editorOpenerInstalled = new WeakSet<object>();
let releaseHookInstalled = false;
const clientsWithHandlers = new WeakSet<LspClient>();

/**
 * Refresh invalidation channels for Monaco providers that expose an
 * `onDidChange` event (semantic tokens, inlay hints, code lenses).
 * Servers ask for a refetch with a workspace refresh notification;
 * firing the channel makes Monaco re-query every model of the
 * language. Bursts coalesce into one firing per window.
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

function toLspRange(range: {
	startLineNumber: number;
	startColumn: number;
	endLineNumber: number;
	endColumn: number;
}): LspRange {
	return {
		start: { line: range.startLineNumber - 1, character: range.startColumn - 1 },
		end: { line: range.endLineNumber - 1, character: range.endColumn - 1 },
	};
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

function markerTagsFor(monaco: Monaco, tags: number[] | undefined): MarkerTagValue[] | undefined {
	if (!tags || tags.length === 0) return undefined;
	const kinds = monaco.MarkerTag;
	const mapped: MarkerTagValue[] = [];
	for (const tag of tags) {
		if (tag === 1) mapped.push(kinds.Unnecessary);
		else if (tag === 2) mapped.push(kinds.Deprecated);
	}
	return mapped.length > 0 ? mapped : undefined;
}

function applyDiagnostics(
	monaco: Monaco,
	conn: string,
	uri: string,
	diagnostics: DiagnosticLike[],
	sourceKey = 'wf-lsp',
): void {
	const rel = relPathFromWfUri(uri);
	if (rel === null) return;
	const entries: ProblemEntry[] = diagnostics.map((diagnostic) => ({
		severity: diagnostic.severity ?? 1,
		message: diagnostic.message ?? '',
		source: diagnostic.source,
		code: lspDiagnosticCode(diagnostic.code),
		tags: lspDiagnosticTags(diagnostic.tags),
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
				code: entry.code,
				tags: markerTagsFor(monaco, entry.tags),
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
const pullResultIds = new WeakMap<MonacoModel, Map<string, string>>();

function getPullResultId(model: MonacoModel, sourceKey: string): string | undefined {
	return pullResultIds.get(model)?.get(sourceKey);
}

function setPullResultId(model: MonacoModel, sourceKey: string, resultId: string | null): void {
	let bySource = pullResultIds.get(model);
	if (resultId === null) {
		bySource?.delete(sourceKey);
		return;
	}
	if (!bySource) {
		bySource = new Map();
		pullResultIds.set(model, bySource);
	}
	bySource.set(sourceKey, resultId);
}

/** Pull the diagnostic report for one model from a client whose
 * server declared the pull model. The previous result id is sent so
 * the server may answer `unchanged`; results computed against a
 * superseded model version are dropped. */
function pullDiagnostics(monaco: Monaco, model: MonacoModel, client: LspClient): void {
	if (!client.isInitialized() || !client.hasCapability('diagnosticProvider')) return;
	const uri = wfUriForModel(model);
	if (!uri) return;
	const sourceKey = diagSourceKey(client);
	const previousResultId = getPullResultId(model, sourceKey);
	const version = model.getVersionId();
	void client
		.sendRequest<{
			kind?: string;
			resultId?: string;
			items?: DiagnosticLike[];
		}>('textDocument/diagnostic', {
			textDocument: { uri },
			...(previousResultId ? { previousResultId } : {}),
		})
		.then((result) => {
			if (!result) return;
			if (result.kind === 'unchanged') {
				if (typeof result.resultId === 'string') {
					setPullResultId(model, sourceKey, result.resultId);
				}
				return;
			}
			if (model.getVersionId() !== version) return;
			applyDiagnostics(monaco, client.conn, uri, result.items ?? [], sourceKey);
			setPullResultId(
				model,
				sourceKey,
				typeof result.resultId === 'string' ? result.resultId : null,
			);
		})
		.catch(() => undefined);
}

/** Pull diagnostics for every open model served by one client. */
function pullDiagnosticsForClient(monaco: Monaco, client: LspClient): void {
	for (const model of monaco.editor.getModels()) {
		const location = modelLocation(model);
		if (!location) continue;
		const clients = findLspClients(location.conn, model.getLanguageId(), location.path);
		if (clients.includes(client)) pullDiagnostics(monaco, model, client);
	}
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

function showServerMessage(type: number | undefined, message: string | undefined): void {
	if (typeof message !== 'string' || message.length === 0) return;
	if (type === 1) toasts.error(message);
	else if (type === 2) toasts.warning(message);
	else toasts.info(message);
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
			diagnostics?: DiagnosticLike[];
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
						code: entry.code,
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
	client.onNotification('workspace/codeLens/refresh', () => {
		scheduleProviderRefresh(monaco, 'codeLens', client.languageId);
	});
	client.onNotification('workspace/diagnostic/refresh', () => {
		for (const model of monaco.editor.getModels()) {
			const location = modelLocation(model);
			if (!location) continue;
			const clients = findLspClients(location.conn, model.getLanguageId(), location.path);
			if (clients.includes(client)) pullDiagnostics(monaco, model, client);
		}
	});
	client.onNotification('window/showMessage', (params) => {
		const payload = params as { type?: number; message?: string } | null;
		showServerMessage(payload?.type, payload?.message);
	});
	client.onRequest('window/showMessageRequest', (params) => {
		const payload = params as { type?: number; message?: string } | null;
		showServerMessage(payload?.type, payload?.message);
		return null;
	});
	client.onNotification('window/logMessage', (params) => {
		const payload = params as { message?: string } | null;
		if (typeof payload?.message === 'string') {
			console.debug(`[lsp ${client.conn || 'workspace'}]`, payload.message);
		}
	});
	client.onRequest('window/showDocument', (params) => {
		const payload = params as {
			uri?: unknown;
			external?: unknown;
			selection?: { start?: { line?: number; character?: number } };
		} | null;
		const uri = typeof payload?.uri === 'string' ? payload.uri : null;
		if (!uri) return { success: false };
		if (payload?.external === true || !uri.startsWith('wf://')) {
			if (/^https?:\/\//i.test(uri) && typeof window !== 'undefined') {
				window.open(uri, '_blank', 'noopener,noreferrer');
				return { success: true };
			}
			return { success: false };
		}
		const rel = relPathFromWfUri(uri);
		if (rel === null) return { success: false };
		const selection = payload?.selection;
		const line = typeof selection?.start?.line === 'number' ? selection.start.line + 1 : null;
		const col =
			typeof selection?.start?.character === 'number' ? selection.start.character + 1 : null;
		void ide.openFile(rel, false, line, col, client.conn);
		return { success: true };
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

function installEditorOpener(monaco: Monaco): void {
	if (editorOpenerInstalled.has(monaco)) return;
	editorOpenerInstalled.add(monaco);
	monaco.editor.registerEditorOpener({
		openCodeEditor(_source, resource, selectionOrPosition) {
			const location = connPathFromFileUri(resource);
			if (!location) return false;
			let line: number | null = null;
			let col: number | null = null;
			if (selectionOrPosition) {
				if ('startLineNumber' in selectionOrPosition) {
					line = selectionOrPosition.startLineNumber;
					col = selectionOrPosition.startColumn;
				} else if ('lineNumber' in selectionOrPosition) {
					line = selectionOrPosition.lineNumber;
					col = selectionOrPosition.column;
				}
			}
			void ide.openFile(location.path, false, line, col, location.conn);
			return true;
		},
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
		if (!lastMonaco) continue;
		if (client.diagnosticInterFileDependencies()) pullDiagnosticsForClient(lastMonaco, client);
		else pullDiagnostics(lastMonaco, model, client);
	}
}

/** Notify the servers serving one saved path (saves that bypass
 * the editor component, e.g. toolbar or shortcut saves). Call
 * only after the write completed successfully. */
export function lspSavedForPath(conn: string, path: string): void {
	const uri = wfUriForRelPath(path);
	forEachLspClientOfConn(conn, (client) => {
		if (!client.isInitialized() || !client.hasDocument(uri)) return;
		client.didSave(uri);
		if (!lastMonaco) return;
		if (client.diagnosticInterFileDependencies()) {
			pullDiagnosticsForClient(lastMonaco, client);
			return;
		}
		const model = lastMonaco.editor.getModel(fileUriForPath(lastMonaco, conn, path));
		if (model) pullDiagnostics(lastMonaco, model, client);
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

type RawDocumentSymbol = {
	name: string;
	detail?: string;
	kind?: number;
	range?: LspRange;
	selectionRange?: LspRange;
	location?: LspLocation;
	containerName?: string;
	children?: RawDocumentSymbol[];
};

/** Document symbols for one workspace file from the first server
 * that answers, flattened with depth. Null when no server answers, so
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
	const clients = findLspClients(conn, languageId, path).filter(
		(client) => client.isInitialized() && client.hasCapability('documentSymbolProvider'),
	);
	for (const client of clients) {
		const result = (await client
			.sendRequest('textDocument/documentSymbol', {
				textDocument: { uri: wfUriForRelPath(path) },
			})
			.catch(() => null)) as unknown[] | null;
		if (!result || result.length === 0) continue;
		const out: Array<{
			name: string;
			line: number;
			endLine: number;
			depth: number;
			kind: string;
		}> = [];
		const walk = (symbol: RawDocumentSymbol, depth: number): void => {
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
		for (const symbol of result as RawDocumentSymbol[]) walk(symbol, 0);
		return out;
	}
	return null;
}

/** Workspace-wide symbol search across the initialized clients for
 * the connection that declared the capability. */
export async function searchWorkspaceSymbols(
	conn: string,
	languageId: string,
	query: string,
): Promise<LspSymbolHit[]> {
	const candidates = findLspClients(conn, languageId).filter(
		(client) => client.isInitialized() && client.hasCapability('workspaceSymbolProvider'),
	);
	if (candidates.length === 0) {
		const fallback = findAnyLspClient(conn, languageId);
		if (fallback?.isInitialized() && fallback.hasCapability('workspaceSymbolProvider')) {
			candidates.push(fallback);
		}
	}
	if (candidates.length === 0) return [];
	const hits: LspSymbolHit[] = [];
	const seen = new Set<string>();
	for (const client of candidates) {
		const result = (await client
			.sendRequest('workspace/symbol', { query })
			.catch(() => null)) as Array<{
			name?: string;
			kind?: number;
			location?: LspLocation;
		}> | null;
		if (!result) continue;
		for (const item of result) {
			const location = item.location;
			if (!location || typeof item.name !== 'string') continue;
			const rel = relPathFromWfUri(location.uri);
			if (rel === null) continue;
			const line = location.range.start.line + 1;
			const column = location.range.start.character + 1;
			const key = `${rel}:${line}:${column}:${item.name}`;
			if (seen.has(key)) continue;
			seen.add(key);
			hits.push({
				name: item.name,
				path: rel,
				line,
				column,
				kind: lspSymbolKindName(item.kind),
			});
		}
	}
	return hits;
}

/** Initialized clients serving one model, preferred server first. */
function clientsFor(model: MonacoModel): LspClient[] {
	const location = modelLocation(model);
	if (!location) return [];
	return findLspClients(location.conn, model.getLanguageId(), location.path).filter((client) =>
		client.isInitialized(),
	);
}

function hasContent(result: unknown): boolean {
	if (result === null || result === undefined) return false;
	if (Array.isArray(result)) return result.length > 0;
	return true;
}

/** Try clients in preferred order and return the first non-empty result. */
async function firstResult<T>(
	clients: LspClient[],
	capability: string,
	run: (client: LspClient) => Promise<T | null>,
): Promise<T | null> {
	for (const client of clients) {
		if (!client.hasCapability(capability)) continue;
		try {
			const result = await run(client);
			if (hasContent(result)) return result;
		} catch {
			// A failing server falls through to the next candidate.
		}
	}
	return null;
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
	// File create/rename/delete operations are skipped; only text
	// edits with workspace-relative targets are landed on models.
	const { edits } = collectWorkspaceEdits(edit);
	return {
		edits: edits.map((entry) => ({
			resource: fileUriForPath(monaco, conn, entry.relPath),
			textEdit: { range: rangeOf(monaco, entry.range), text: entry.newText },
			versionId: undefined,
		})),
	};
}

interface RawCompletionItem {
	label: string | { label: string };
	labelDetails?: { detail?: string; description?: string };
	kind?: number;
	tags?: number[];
	detail?: string;
	documentation?: unknown;
	preselect?: boolean;
	insertText?: string;
	insertTextFormat?: number;
	textEdit?: {
		newText: string;
		range?: LspRange;
		insert?: LspRange;
		replace?: LspRange;
	};
	additionalTextEdits?: Array<{ range: LspRange; newText: string }>;
	commitCharacters?: string[];
	filterText?: string;
	sortText?: string;
}

interface CodeActionEntry {
	raw: unknown;
	client: LspClient;
	model: MonacoModel;
	location: { conn: string; path: string };
}

interface RawInlayHint {
	position: { line: number; character: number };
	label:
		| string
		| Array<{
				label: string;
				tooltip?: unknown;
				location?: { uri: string; range: LspRange };
				command?: LspCommand;
		  }>;
	tooltip?: unknown;
	kind?: number;
	paddingLeft?: boolean;
	paddingRight?: boolean;
	textEdits?: Array<{ range: LspRange; newText: string }>;
	data?: unknown;
}

interface InlayHintEntry {
	raw: unknown;
	client: LspClient;
	location: { conn: string; path: string };
	languageId: string;
}

interface RawDocumentLink {
	range: LspRange;
	target?: string;
	tooltip?: string;
	data?: unknown;
}

interface LinkEntry {
	raw: RawDocumentLink;
	client: LspClient;
	location: { conn: string; path: string };
}

interface RawCodeLens {
	range: LspRange;
	command?: LspCommand;
	data?: unknown;
}

interface CodeLensEntry {
	raw: RawCodeLens;
	client: LspClient;
	model: MonacoModel;
	location: { conn: string; path: string };
}

const rawCompletionItems = new WeakMap<object, RawCompletionItem>();
const completionClients = new WeakMap<object, LspClient>();
const codeActionEntries = new WeakMap<object, CodeActionEntry>();
const rawInlayHints = new WeakMap<object, InlayHintEntry>();
const rawDocumentLinks = new WeakMap<object, LinkEntry>();
const rawCodeLenses = new WeakMap<object, CodeLensEntry>();
const colorClients = new WeakMap<object, LspClient>();

interface SemanticCache {
	client: LspClient;
	resultId: string | null;
	data: Uint32Array;
}
const semanticCache = new WeakMap<MonacoModel, SemanticCache>();

function toMonacoCommand(
	command: LspCommand,
	location: { conn: string; path: string },
	languageId: string,
	client: LspClient,
): MonacoLanguagesNS.Command {
	return {
		id: 'wf-lsp.executeCommand',
		title: command.title,
		arguments: [
			{
				conn: location.conn,
				languageId,
				path: location.path,
				sessionId: client.sessionInfo()?.id,
				command,
			},
		],
	};
}

function completionRange(
	monaco: Monaco,
	model: MonacoModel,
	position: MonacoPosition,
	item: RawCompletionItem,
	wordRange: InstanceType<typeof monaco.Range>,
): MonacoLanguagesNS.CompletionItem['range'] {
	const edit = item.textEdit;
	const singleLine = (range: LspRange) => range.start.line === range.end.line;
	if (edit?.insert && edit?.replace && singleLine(edit.insert) && singleLine(edit.replace)) {
		return {
			insert: rangeOf(monaco, edit.insert),
			replace: rangeOf(monaco, edit.replace),
		};
	}
	const range = edit?.range;
	if (range && singleLine(range)) {
		const converted = rangeOf(monaco, range);
		const positionLine = position.lineNumber;
		if (converted.startLineNumber <= positionLine && converted.endLineNumber >= positionLine) {
			return converted;
		}
	}
	return { insert: wordRange, replace: wordRange };
}

function completionAdditionalEdits(
	monaco: Monaco,
	edits: Array<{ range: LspRange; newText: string }> | undefined,
): MonacoLanguagesNS.CompletionItem['additionalTextEdits'] {
	if (!edits || edits.length === 0) return undefined;
	return edits.map((edit) => ({
		range: rangeOf(monaco, edit.range),
		text: edit.newText,
		forceMoveMarkers: false,
	}));
}

function completionLabel(
	labelText: string,
	labelDetails: { detail?: string; description?: string } | undefined,
): MonacoLanguagesNS.CompletionItem['label'] {
	if (!labelDetails) return labelText;
	const label: MonacoLanguagesNS.CompletionItemLabel = { label: labelText };
	if (typeof labelDetails.detail === 'string' && labelDetails.detail.length > 0) {
		label.detail = labelDetails.detail;
	}
	if (typeof labelDetails.description === 'string' && labelDetails.description.length > 0) {
		label.description = labelDetails.description;
	}
	return label.detail || label.description ? label : labelText;
}

function buildCompletionItem(
	monaco: Monaco,
	model: MonacoModel,
	position: MonacoPosition,
	item: RawCompletionItem,
	wordRange: InstanceType<typeof monaco.Range>,
	client: LspClient,
): MonacoLanguagesNS.CompletionItem {
	const labelText = typeof item.label === 'string' ? item.label : item.label.label;
	const tags =
		Array.isArray(item.tags) && item.tags.includes(1)
			? [monaco.languages.CompletionItemTag.Deprecated]
			: undefined;
	const commitCharacters = Array.isArray(item.commitCharacters)
		? item.commitCharacters.filter((ch) => typeof ch === 'string' && ch.length === 1)
		: undefined;
	const suggestion: MonacoLanguagesNS.CompletionItem = {
		label: completionLabel(labelText, item.labelDetails),
		kind: completionKind(monaco, item.kind),
		tags,
		detail: item.detail,
		documentation: markupValue(item.documentation),
		preselect: item.preselect,
		insertText: item.textEdit?.newText ?? item.insertText ?? labelText,
		insertTextRules:
			item.insertTextFormat === 2
				? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
				: undefined,
		commitCharacters:
			commitCharacters && commitCharacters.length > 0 ? commitCharacters : undefined,
		additionalTextEdits: completionAdditionalEdits(monaco, item.additionalTextEdits),
		filterText: item.filterText ?? labelText,
		sortText: item.sortText,
		range: completionRange(monaco, model, position, item, wordRange),
	};
	rawCompletionItems.set(suggestion, item);
	completionClients.set(suggestion, client);
	return suggestion;
}

function applyResolvedCompletionItem(
	monaco: Monaco,
	item: MonacoLanguagesNS.CompletionItem,
	resolved: RawCompletionItem,
): void {
	const labelText = typeof resolved.label === 'string' ? resolved.label : resolved.label.label;
	if (resolved.labelDetails) {
		item.label = completionLabel(labelText, resolved.labelDetails);
	}
	item.documentation = markupValue(resolved.documentation) ?? item.documentation;
	if (resolved.detail !== undefined) item.detail = resolved.detail;
	if (resolved.additionalTextEdits) {
		item.additionalTextEdits =
			completionAdditionalEdits(monaco, resolved.additionalTextEdits) ?? item.additionalTextEdits;
	}
	if (Array.isArray(resolved.tags)) {
		item.tags = resolved.tags.includes(1)
			? [monaco.languages.CompletionItemTag.Deprecated]
			: undefined;
	}
	if (Array.isArray(resolved.commitCharacters)) {
		const chars = resolved.commitCharacters.filter(
			(ch) => typeof ch === 'string' && ch.length === 1,
		);
		if (chars.length > 0) item.commitCharacters = chars;
	}
	if (resolved.preselect !== undefined) item.preselect = resolved.preselect;
	const insertText = resolved.textEdit?.newText ?? resolved.insertText;
	if (insertText !== undefined) item.insertText = insertText;
	if (resolved.insertTextFormat !== undefined) {
		item.insertTextRules =
			resolved.insertTextFormat === 2
				? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
				: undefined;
	}
	if (resolved.filterText !== undefined) item.filterText = resolved.filterText;
	if (resolved.sortText !== undefined) item.sortText = resolved.sortText;
}

function convertDocumentSymbols(
	monaco: Monaco,
	conn: string,
	result: unknown[],
): MonacoLanguagesNS.DocumentSymbol[] | null {
	const first = result[0] as RawDocumentSymbol;
	if (first.range && first.selectionRange) {
		const convert = (symbol: RawDocumentSymbol): MonacoLanguagesNS.DocumentSymbol => ({
			name: symbol.name,
			detail: symbol.detail ?? '',
			kind: symbolKind(monaco, symbol.kind),
			tags: [],
			range: rangeOf(monaco, symbol.range as LspRange),
			selectionRange: rangeOf(monaco, symbol.selectionRange as LspRange),
			children: (symbol.children ?? []).map(convert),
		});
		return (result as RawDocumentSymbol[]).map(convert);
	}
	// Flat SymbolInformation results map onto DocumentSymbol
	// with the location range serving as both ranges (Monaco
	// 0.52 types only accept DocumentSymbol[] here).
	const symbols: MonacoLanguagesNS.DocumentSymbol[] = [];
	for (const raw of result as RawDocumentSymbol[]) {
		if (!raw.location) continue;
		const converted = toMonacoLocation(monaco, conn, raw.location);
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
	return symbols.length > 0 ? symbols : null;
}

function signatureCharacterAllowed(client: LspClient, character: string | undefined): boolean {
	if (!character) return true;
	const capability = client.capability('signatureHelpProvider');
	if (!capability || typeof capability !== 'object') return true;
	const record = capability as { triggerCharacters?: unknown; retriggerCharacters?: unknown };
	const triggers = Array.isArray(record.triggerCharacters)
		? record.triggerCharacters.filter((value): value is string => typeof value === 'string')
		: null;
	const retriggers = Array.isArray(record.retriggerCharacters)
		? record.retriggerCharacters.filter((value): value is string => typeof value === 'string')
		: null;
	if (!triggers && !retriggers) return true;
	return Boolean(triggers?.includes(character) || retriggers?.includes(character));
}

function onTypeCharacterAllowed(client: LspClient, character: string): boolean {
	const capability = client.capability('documentOnTypeFormattingProvider');
	if (!capability || typeof capability !== 'object') return true;
	const record = capability as {
		firstTriggerCharacter?: unknown;
		moreTriggerCharacter?: unknown;
	};
	const characters: string[] = [];
	if (typeof record.firstTriggerCharacter === 'string') {
		characters.push(record.firstTriggerCharacter);
	}
	if (Array.isArray(record.moreTriggerCharacter)) {
		for (const value of record.moreTriggerCharacter) {
			if (typeof value === 'string') characters.push(value);
		}
	}
	if (characters.length === 0) return true;
	return characters.includes(character);
}

function linkTargetUrl(
	monaco: Monaco,
	conn: string,
	target: string | undefined,
): MonacoLanguagesNS.ILink['url'] | undefined {
	if (!target) return undefined;
	const rel = relPathFromWfUri(target);
	if (rel !== null) return fileUriForPath(monaco, conn, rel);
	return target;
}

function convertInlayHint(
	monaco: Monaco,
	location: { conn: string; path: string },
	languageId: string,
	client: LspClient,
	hint: RawInlayHint,
): MonacoLanguagesNS.InlayHint {
	const kinds = monaco.languages.InlayHintKind;
	const label: MonacoLanguagesNS.InlayHint['label'] =
		typeof hint.label === 'string'
			? hint.label
			: hint.label.map((part) => {
					const converted: MonacoLanguagesNS.InlayHintLabelPart = { label: part.label };
					const tooltip = markupValue(part.tooltip);
					if (tooltip) converted.tooltip = tooltip;
					if (part.location) {
						const loc = toMonacoLocation(monaco, location.conn, part.location);
						if (loc) converted.location = loc;
					}
					if (part.command) {
						converted.command = toMonacoCommand(part.command, location, languageId, client);
					}
					return converted;
				});
	return {
		position: {
			lineNumber: hint.position.line + 1,
			column: hint.position.character + 1,
		},
		label,
		tooltip: markupValue(hint.tooltip),
		textEdits: hint.textEdits?.map((edit) => ({
			range: rangeOf(monaco, edit.range),
			text: edit.newText,
		})),
		kind: hint.kind === 2 ? kinds.Parameter : hint.kind === 1 ? kinds.Type : undefined,
		paddingLeft: hint.paddingLeft,
		paddingRight: hint.paddingRight,
	};
}

/** Run save-time code actions (`source.organizeImports` then
 * `source.fixAll`) requested from every server serving the model.
 * Returns true when at least one edit or command landed. */
export async function applyLspCodeActionsOnSave(
	monaco: Monaco,
	model: MonacoModel,
): Promise<boolean> {
	const location = modelLocation(model);
	const uri = wfUriForModel(model);
	if (!location || !uri) return false;
	const clients = clientsFor(model).filter((client) => client.hasCapability('codeActionProvider'));
	if (clients.length === 0) return false;
	let applied = false;
	for (const client of clients) {
		const actions = (await client
			.sendRequest<unknown[]>('textDocument/codeAction', {
				textDocument: { uri },
				range: toLspRange(model.getFullModelRange()),
				context: {
					diagnostics: [],
					only: ['source.fixAll', 'source.organizeImports'],
					triggerKind: 1,
				},
			})
			.catch(() => null)) as Array<{
			kind?: string;
			edit?: unknown;
			command?: LspCommand;
		}> | null;
		if (!Array.isArray(actions) || actions.length === 0) continue;
		const relevant = actions.filter((action) => {
			if (!action || typeof action !== 'object') return false;
			const kind = typeof action.kind === 'string' ? action.kind : '';
			return kind.startsWith('source.fixAll') || kind.startsWith('source.organizeImports');
		});
		const ordered = [...relevant].sort((a, b) => {
			const rank = (kind: string | undefined): number =>
				typeof kind === 'string' && kind.startsWith('source.organizeImports') ? 0 : 1;
			return rank(a.kind) - rank(b.kind);
		});
		for (const original of ordered) {
			let action = original;
			if (!action.edit && action.command && client.allowsCommand(action.command.command)) {
				const resolved = await client
					.sendRequest<typeof action>('codeAction/resolve', original)
					.catch(() => null);
				if (resolved) action = resolved;
			}
			if (action.edit) {
				const result = applyServerWorkspaceEdit(monaco, location.conn, action.edit);
				if (result.applied) applied = true;
			} else if (action.command && client.allowsCommand(action.command.command)) {
				const result = await client
					.sendRequest<unknown>('workspace/executeCommand', action.command)
					.catch(() => null);
				if (result !== null && typeof result === 'object') {
					const editResult = applyServerWorkspaceEdit(monaco, location.conn, result);
					if (editResult.applied) applied = true;
				}
			}
		}
	}
	return applied;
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
	installEditorOpener(monaco);
	if (pending.length === 0) return;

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
				command?: LspCommand;
			} | null;
			if (!data?.conn || !data.languageId || !data.path || !data.command) return;
			const client =
				(data.sessionId ? findLspClientBySession(data.sessionId) : undefined) ??
				clientsForModelPath(data.conn, data.languageId, data.path)[0];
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
				const clients = clientsFor(model).filter((client) => client.hasCapability('hoverProvider'));
				if (clients.length === 0) return null;
				const parts: string[] = [];
				let range: LspRange | undefined;
				await Promise.all(
					clients.map(async (client) => {
						const result = (await client
							.sendRequest<{ contents?: unknown; range?: LspRange }>(
								'textDocument/hover',
								positionParams(model, position),
								token,
							)
							.catch(() => null)) as { contents?: unknown; range?: LspRange } | null;
						if (!result) return;
						const collect = (entry: unknown) => {
							const markup = markupValue(entry);
							if (markup) parts.push(markup.value);
						};
						if (Array.isArray(result.contents)) result.contents.forEach(collect);
						else collect(result.contents);
						if (!range && result.range) range = result.range;
					}),
				);
				if (parts.length === 0) return null;
				const merged = [...new Set(parts)].join('\n\n---\n\n');
				return {
					contents: [{ value: merged }],
					range: range ? rangeOf(monaco, range) : undefined,
				};
			},
		});

		monaco.languages.registerCompletionItemProvider(languageId, {
			triggerCharacters: ['.', ':', '/', '"', "'", '`', '@', '#'],
			async provideCompletionItems(model, position, _context, token) {
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('completionProvider'),
				);
				if (clients.length === 0) return { suggestions: [] };
				const results = await Promise.all(
					clients.map(async (client) => {
						const result = (await client
							.sendRequest<
								RawCompletionItem[] | { isIncomplete?: boolean; items: RawCompletionItem[] }
							>('textDocument/completion', positionParams(model, position), token)
							.catch(() => null)) as
							RawCompletionItem[] | { isIncomplete?: boolean; items: RawCompletionItem[] } | null;
						return { client, result };
					}),
				);
				const word = model.getWordUntilPosition(position);
				const wordRange = new monaco.Range(
					position.lineNumber,
					word.startColumn,
					position.lineNumber,
					word.endColumn,
				);
				const suggestions: MonacoLanguagesNS.CompletionItem[] = [];
				const seen = new Set<string>();
				let incomplete = false;
				for (const { client, result } of results) {
					if (!result) continue;
					if (!Array.isArray(result) && result.isIncomplete) incomplete = true;
					const items = Array.isArray(result) ? result : (result.items ?? []);
					for (const item of items) {
						const labelText = typeof item.label === 'string' ? item.label : item.label.label;
						const key = `${labelText}\u0000${item.kind ?? 0}`;
						if (seen.has(key)) continue;
						seen.add(key);
						suggestions.push(buildCompletionItem(monaco, model, position, item, wordRange, client));
					}
				}
				return { suggestions, incomplete };
			},
			async resolveCompletionItem(item, token) {
				const raw = rawCompletionItems.get(item);
				const client = completionClients.get(item);
				if (!raw || !client) return item;
				const resolved = (await client
					.sendRequest<RawCompletionItem>('completionItem/resolve', raw, token)
					.catch(() => null)) as RawCompletionItem | null;
				if (!resolved) return item;
				applyResolvedCompletionItem(monaco, item, resolved);
				return item;
			},
		});

		monaco.languages.registerDefinitionProvider(languageId, {
			async provideDefinition(model, position, token) {
				const location = modelLocation(model);
				if (!location) return null;
				const clients = clientsFor(model);
				const result = await firstResult(clients, 'definitionProvider', async (client) => {
					const response = await client
						.sendRequest('textDocument/definition', positionParams(model, position), token)
						.catch(() => null);
					const locations = toMonacoLocations(monaco, location.conn, response);
					return locations.length > 0 ? locations : null;
				});
				if (result) return result;
				if (clients.length === 0) {
					const word = model.getWordAtPosition(position);
					if (!word) return null;
					const range = sameFileDefinitionRange(
						model.getValue(),
						word.word,
						position.lineNumber - 1,
					);
					if (!range) return null;
					return [{ uri: model.uri, range: rangeOf(monaco, range) }];
				}
				return null;
			},
		});

		monaco.languages.registerDeclarationProvider(languageId, {
			async provideDeclaration(model, position, token) {
				const location = modelLocation(model);
				if (!location) return null;
				return firstResult(clientsFor(model), 'declarationProvider', async (client) => {
					const response = await client
						.sendRequest('textDocument/declaration', positionParams(model, position), token)
						.catch(() => null);
					const locations = toMonacoLocations(monaco, location.conn, response);
					return locations.length > 0 ? locations : null;
				});
			},
		});

		monaco.languages.registerImplementationProvider(languageId, {
			async provideImplementation(model, position, token) {
				const location = modelLocation(model);
				if (!location) return null;
				return firstResult(clientsFor(model), 'implementationProvider', async (client) => {
					const response = await client
						.sendRequest('textDocument/implementation', positionParams(model, position), token)
						.catch(() => null);
					const locations = toMonacoLocations(monaco, location.conn, response);
					return locations.length > 0 ? locations : null;
				});
			},
		});

		monaco.languages.registerTypeDefinitionProvider(languageId, {
			async provideTypeDefinition(model, position, token) {
				const location = modelLocation(model);
				if (!location) return null;
				return firstResult(clientsFor(model), 'typeDefinitionProvider', async (client) => {
					const response = await client
						.sendRequest('textDocument/typeDefinition', positionParams(model, position), token)
						.catch(() => null);
					const locations = toMonacoLocations(monaco, location.conn, response);
					return locations.length > 0 ? locations : null;
				});
			},
		});

		monaco.languages.registerReferenceProvider(languageId, {
			async provideReferences(model, position, context, token) {
				const location = modelLocation(model);
				if (!location) return null;
				return firstResult(clientsFor(model), 'referencesProvider', async (client) => {
					const response = await client
						.sendRequest(
							'textDocument/references',
							{
								...(positionParams(model, position) as object),
								context: { includeDeclaration: context.includeDeclaration },
							},
							token,
						)
						.catch(() => null);
					const locations = toMonacoLocations(monaco, location.conn, response);
					return locations.length > 0 ? locations : null;
				});
			},
		});

		monaco.languages.registerDocumentSymbolProvider(languageId, {
			async provideDocumentSymbols(model, token) {
				const location = modelLocation(model);
				if (!location) return null;
				const raw = await firstResult(
					clientsFor(model),
					'documentSymbolProvider',
					async (client) => {
						const result = (await client
							.sendRequest(
								'textDocument/documentSymbol',
								{ textDocument: { uri: wfUriForModel(model) } },
								token,
							)
							.catch(() => null)) as unknown[] | null;
						return Array.isArray(result) && result.length > 0 ? result : null;
					},
				);
				if (!raw) return null;
				return convertDocumentSymbols(monaco, location.conn, raw);
			},
		});

		monaco.languages.registerDocumentFormattingEditProvider(languageId, {
			async provideDocumentFormattingEdits(model, _formattingOptions, token) {
				const options = model.getOptions();
				return firstResult(clientsFor(model), 'documentFormattingProvider', async (client) => {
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
					if (!result || result.length === 0) return null;
					return result.map((edit) => ({
						range: rangeOf(monaco, edit.range),
						text: edit.newText,
					}));
				});
			},
		});

		monaco.languages.registerRenameProvider(languageId, {
			async provideRenameEdits(model, position, newName, token) {
				const location = modelLocation(model);
				if (!location) return null;
				return firstResult(clientsFor(model), 'renameProvider', async (client) => {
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
					const converted = workspaceEditToMonaco(monaco, location.conn, result);
					return converted.edits.length > 0 ? converted : null;
				});
			},
			async resolveRenameLocation(model, position, token) {
				for (const client of clientsFor(model)) {
					if (!client.hasCapability('renameProvider')) continue;
					const result = (await client
						.sendRequest('textDocument/prepareRename', positionParams(model, position), token)
						.catch(() => null)) as LspRange | { range?: LspRange } | null;
					const range = result && 'start' in result ? result : result?.range;
					if (!range) continue;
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
				}
				return null;
			},
		});

		monaco.languages.registerSignatureHelpProvider(languageId, {
			signatureHelpTriggerCharacters: ['(', ',', '['],
			signatureHelpRetriggerCharacters: ['(', ',', '['],
			async provideSignatureHelp(model, position, token, context) {
				const triggerCharacter = context?.triggerCharacter;
				for (const client of clientsFor(model)) {
					if (!client.hasCapability('signatureHelpProvider')) continue;
					if (!signatureCharacterAllowed(client, triggerCharacter)) continue;
					const result = (await client
						.sendRequest('textDocument/signatureHelp', positionParams(model, position), token)
						.catch(() => null)) as {
						signatures?: Array<{
							label: string | Array<{ label: string }>;
							documentation?: unknown;
							parameters?: Array<{
								label: string | [number, number];
								documentation?: unknown;
							}>;
						}>;
						activeSignature?: number;
						activeParameter?: number;
					} | null;
					if (!result || !result.signatures || result.signatures.length === 0) continue;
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
				}
				return null;
			},
		});

		const toMonacoAction = (
			model: MonacoModel,
			location: { conn: string; path: string },
			raw: unknown,
			ownerClient: LspClient,
		): MonacoLanguagesNS.CodeAction | null => {
			if (raw === null || typeof raw !== 'object') return null;
			const item = raw as {
				title?: string;
				kind?: string;
				edit?: unknown;
				command?: LspCommand;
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
					? toMonacoCommand(item.command, location, model.getLanguageId(), ownerClient)
					: undefined,
			};
			codeActionEntries.set(action, { raw, client: ownerClient, model, location });
			return action;
		};

		monaco.languages.registerCodeActionProvider(
			languageId,
			{
				async provideCodeActions(model, range, context, token) {
					const location = modelLocation(model);
					if (!location) return { actions: [], dispose() {} };
					const clients = clientsFor(model).filter((client) =>
						client.hasCapability('codeActionProvider'),
					);
					if (clients.length === 0) return { actions: [], dispose() {} };
					const severityToLsp = (severity: number): number => {
						// Monaco MarkerSeverity: Hint 1, Info 2, Warning 4, Error 8.
						if (severity === 8) return 1;
						if (severity === 4) return 2;
						if (severity === 2) return 3;
						return 4;
					};
					const diagnostics = context.markers.map((marker) => ({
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
						code: lspDiagnosticCode(marker.code),
						message: marker.message,
						source: marker.source,
						...(marker.tags ? { tags: marker.tags } : {}),
					}));
					const results = await Promise.all(
						clients.map(async (client) => {
							const result = (await client
								.sendRequest<unknown[]>(
									'textDocument/codeAction',
									{
										textDocument: { uri: wfUriForModel(model) },
										range: toLspRange(range),
										context: {
											diagnostics,
											...(context.only ? { only: [context.only] } : {}),
											triggerKind: context.trigger === 2 ? 2 : 1,
										},
									},
									token,
								)
								.catch(() => null)) as unknown[] | null;
							return { client, result };
						}),
					);
					const actions: MonacoLanguagesNS.CodeAction[] = [];
					for (const { client, result } of results) {
						if (!Array.isArray(result)) continue;
						for (const raw of result) {
							const action = toMonacoAction(model, location, raw, client);
							if (action) actions.push(action);
						}
					}
					return { actions, dispose() {} };
				},
				async resolveCodeAction(action) {
					const entry = codeActionEntries.get(action);
					if (!entry) return action;
					const resolved = await entry.client
						.sendRequest('codeAction/resolve', entry.raw)
						.catch(() => null);
					if (!resolved) return action;
					return toMonacoAction(entry.model, entry.location, resolved, entry.client) ?? action;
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
				const options = model.getOptions();
				return firstResult(clientsFor(model), 'documentRangeFormattingProvider', async (client) => {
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
					if (!result || result.length === 0) return null;
					return result.map((edit) => ({
						range: rangeOf(monaco, edit.range),
						text: edit.newText,
					}));
				});
			},
		});

		monaco.languages.registerOnTypeFormattingEditProvider(languageId, {
			autoFormatTriggerCharacters: ['\n', ';', '}'],
			async provideOnTypeFormattingEdits(model, position, ch, _options, token) {
				const options = model.getOptions();
				return firstResult(
					clientsFor(model),
					'documentOnTypeFormattingProvider',
					async (client) => {
						if (!onTypeCharacterAllowed(client, ch)) return null;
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
						if (!result || result.length === 0) return null;
						return result.map((edit) => ({
							range: rangeOf(monaco, edit.range),
							text: edit.newText,
						}));
					},
				);
			},
		});

		monaco.languages.registerFoldingRangeProvider(languageId, {
			async provideFoldingRanges(model, _context, token) {
				const result = await firstResult(
					clientsFor(model),
					'foldingRangeProvider',
					async (client) => {
						const response = (await client
							.sendRequest(
								'textDocument/foldingRange',
								{ textDocument: { uri: wfUriForModel(model) } },
								token,
							)
							.catch(() => null)) as Array<{
							startLine: number;
							endLine: number;
							kind?: unknown;
						}> | null;
						return Array.isArray(response) && response.length > 0 ? response : null;
					},
				);
				if (!result) return [];
				const kinds = monaco.languages.FoldingRangeKind;
				return result.map((fold) => {
					const kind = foldingKindFor(fold.kind);
					return {
						start: fold.startLine + 1,
						end: fold.endLine + 1,
						kind:
							kind === 'comment'
								? kinds.Comment
								: kind === 'imports'
									? kinds.Imports
									: kind === 'region'
										? kinds.Region
										: undefined,
					};
				});
			},
		});

		monaco.languages.registerSelectionRangeProvider(languageId, {
			async provideSelectionRanges(model, positions, token) {
				const result = await firstResult(
					clientsFor(model),
					'selectionRangeProvider',
					async (client) => {
						const response = (await client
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
						return Array.isArray(response) && response.length > 0 ? response : null;
					},
				);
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
				const result = await firstResult(
					clientsFor(model),
					'linkedEditingRangeProvider',
					async (client) => {
						const response = (await client
							.sendRequest(
								'textDocument/linkedEditingRange',
								positionParams(model, position),
								token,
							)
							.catch(() => null)) as { ranges?: LspRange[]; wordPattern?: string } | null;
						return response?.ranges && response.ranges.length > 0 ? response : null;
					},
				);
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

		monaco.languages.registerDocumentHighlightProvider(languageId, {
			async provideDocumentHighlights(model, position, token) {
				const result = await firstResult(
					clientsFor(model),
					'documentHighlightProvider',
					async (client) => {
						const response = (await client
							.sendRequest<Array<{ range: LspRange; kind?: number }>>(
								'textDocument/documentHighlight',
								positionParams(model, position),
								token,
							)
							.catch(() => null)) as Array<{ range: LspRange; kind?: number }> | null;
						return Array.isArray(response) && response.length > 0 ? response : null;
					},
				);
				if (!result) return null;
				const kinds = monaco.languages.DocumentHighlightKind;
				return result.map((entry) => {
					const kind = documentHighlightKind(entry.kind);
					return {
						range: rangeOf(monaco, entry.range),
						kind: kind === 1 ? kinds.Read : kind === 2 ? kinds.Write : kinds.Text,
					};
				});
			},
		});

		monaco.languages.registerLinkProvider(languageId, {
			async provideLinks(model, token) {
				const location = modelLocation(model);
				if (!location) return null;
				const links: MonacoLanguagesNS.ILink[] = [];
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('documentLinkProvider'),
				);
				for (const client of clients) {
					const response = (await client
						.sendRequest<RawDocumentLink[]>(
							'textDocument/documentLink',
							{ textDocument: { uri: wfUriForModel(model) } },
							token,
						)
						.catch(() => null)) as RawDocumentLink[] | null;
					if (!Array.isArray(response) || response.length === 0) continue;
					for (const raw of response) {
						const link: MonacoLanguagesNS.ILink = {
							range: rangeOf(monaco, raw.range),
							url: linkTargetUrl(monaco, location.conn, raw.target),
							tooltip: raw.tooltip,
						};
						rawDocumentLinks.set(link, { raw, client, location });
						links.push(link);
					}
					break;
				}
				return links.length > 0 ? { links } : null;
			},
			async resolveLink(link, token) {
				const entry = rawDocumentLinks.get(link);
				if (!entry) return link;
				const resolved = (await entry.client
					.sendRequest<RawDocumentLink>('documentLink/resolve', entry.raw, token)
					.catch(() => null)) as RawDocumentLink | null;
				if (!resolved) return link;
				if (resolved.target) {
					link.url = linkTargetUrl(monaco, entry.location.conn, resolved.target);
				}
				if (typeof resolved.tooltip === 'string') link.tooltip = resolved.tooltip;
				return link;
			},
		});

		monaco.languages.registerCodeLensProvider(languageId, {
			onDidChange: (listener) =>
				refreshChannel(monaco, 'codeLens', languageId).onDidChange(() => {
					listener(undefined as unknown as MonacoLanguagesNS.CodeLensProvider);
				}),
			async provideCodeLenses(model, token) {
				const location = modelLocation(model);
				if (!location) return { lenses: [], dispose() {} };
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('codeLensProvider'),
				);
				for (const client of clients) {
					const response = (await client
						.sendRequest<RawCodeLens[]>(
							'textDocument/codeLens',
							{ textDocument: { uri: wfUriForModel(model) } },
							token,
						)
						.catch(() => null)) as RawCodeLens[] | null;
					if (!Array.isArray(response) || response.length === 0) continue;
					const lenses: MonacoLanguagesNS.CodeLens[] = response.map((raw) => {
						const lens: MonacoLanguagesNS.CodeLens = {
							range: rangeOf(monaco, raw.range),
							command: raw.command
								? toMonacoCommand(raw.command, location, model.getLanguageId(), client)
								: undefined,
						};
						rawCodeLenses.set(lens, { raw, client, model, location });
						return lens;
					});
					return { lenses, dispose() {} };
				}
				return { lenses: [], dispose() {} };
			},
			async resolveCodeLens(model, codeLens, token) {
				const entry = rawCodeLenses.get(codeLens);
				if (!entry) return codeLens;
				const resolved = (await entry.client
					.sendRequest<RawCodeLens>('textDocument/codeLens/resolve', entry.raw, token)
					.catch(() => null)) as RawCodeLens | null;
				if (!resolved?.command) return codeLens;
				codeLens.command = toMonacoCommand(
					resolved.command,
					entry.location,
					entry.model.getLanguageId(),
					entry.client,
				);
				return codeLens;
			},
		});

		monaco.languages.registerColorProvider(languageId, {
			async provideDocumentColors(model, token) {
				const result = await firstResult(clientsFor(model), 'colorProvider', async (client) => {
					const response = (await client
						.sendRequest<
							Array<{
								range: LspRange;
								color: { red: number; green: number; blue: number; alpha: number };
							}>
						>('textDocument/documentColor', { textDocument: { uri: wfUriForModel(model) } }, token)
						.catch(() => null)) as Array<{
						range: LspRange;
						color: { red: number; green: number; blue: number; alpha: number };
					}> | null;
					return Array.isArray(response) && response.length > 0
						? { client, colors: response }
						: null;
				});
				if (!result) return null;
				return result.colors.map((entry) => {
					const info: MonacoLanguagesNS.IColorInformation = {
						range: rangeOf(monaco, entry.range),
						color: {
							red: entry.color.red,
							green: entry.color.green,
							blue: entry.color.blue,
							alpha: entry.color.alpha,
						},
					};
					colorClients.set(info, result.client);
					return info;
				});
			},
			async provideColorPresentations(model, colorInfo, token) {
				const client =
					colorClients.get(colorInfo) ??
					clientsFor(model).find((candidate) => candidate.hasCapability('colorProvider'));
				if (!client) return null;
				const response = (await client
					.sendRequest<
						Array<{
							label: string;
							textEdit?: { range: LspRange; newText: string };
							additionalTextEdits?: Array<{ range: LspRange; newText: string }>;
						}>
					>(
						'textDocument/colorPresentation',
						{
							textDocument: { uri: wfUriForModel(model) },
							color: colorInfo.color,
							range: toLspRange(colorInfo.range),
						},
						token,
					)
					.catch(() => null)) as Array<{
					label: string;
					textEdit?: { range: LspRange; newText: string };
					additionalTextEdits?: Array<{ range: LspRange; newText: string }>;
				}> | null;
				if (!Array.isArray(response) || response.length === 0) return null;
				return response.map((entry) => ({
					label: entry.label,
					textEdit: entry.textEdit
						? { range: rangeOf(monaco, entry.textEdit.range), text: entry.textEdit.newText }
						: undefined,
					additionalTextEdits: entry.additionalTextEdits?.map((edit) => ({
						range: rangeOf(monaco, edit.range),
						text: edit.newText,
					})),
				}));
			},
		});

		monaco.languages.registerDocumentSemanticTokensProvider(languageId, {
			onDidChange: refreshChannel(monaco, 'semantic', languageId).onDidChange,
			getLegend() {
				return {
					tokenTypes: [...SEMANTIC_TOKEN_TYPES],
					tokenModifiers: [...SEMANTIC_TOKEN_MODIFIERS],
				};
			},
			async provideDocumentSemanticTokens(model, lastResultId, token) {
				const uri = wfUriForModel(model);
				if (!uri) return null;
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('semanticTokensProvider'),
				);
				if (clients.length === 0) return null;
				const cached = semanticCache.get(model);
				if (
					cached &&
					lastResultId &&
					cached.resultId === lastResultId &&
					cached.client.semanticTokensDeltaSupported() &&
					clients.includes(cached.client)
				) {
					const delta = (await cached.client
						.sendRequest<{
							resultId?: string;
							edits?: Array<{ start: number; deleteCount: number; data?: number[] }>;
							data?: number[];
						}>(
							'textDocument/semanticTokens/full/delta',
							{ textDocument: { uri }, previousResultId: lastResultId },
							token,
						)
						.catch(() => null)) as {
						resultId?: string;
						edits?: Array<{ start: number; deleteCount: number; data?: number[] }>;
						data?: number[];
					} | null;
					if (delta) {
						if (Array.isArray(delta.edits)) {
							const edits = delta.edits.map((edit) => ({
								start: edit.start,
								deleteCount: edit.deleteCount,
								data: edit.data ? new Uint32Array(edit.data) : undefined,
							}));
							const next = applySemanticTokenEdits(cached.data, edits);
							if (next) {
								const resultId = delta.resultId ?? lastResultId;
								semanticCache.set(model, {
									client: cached.client,
									resultId,
									data: next,
								});
								return { resultId, edits };
							}
						} else if (Array.isArray(delta.data)) {
							if (delta.data.length === 0) {
								semanticCache.delete(model);
								return null;
							}
							const data = new Uint32Array(delta.data);
							const resultId = typeof delta.resultId === 'string' ? delta.resultId : null;
							semanticCache.set(model, { client: cached.client, resultId, data });
							return resultId ? { resultId, data } : { data };
						}
					}
				}
				for (const client of clients) {
					const result = (await client
						.sendRequest<{ resultId?: string; data?: number[] }>(
							'textDocument/semanticTokens/full',
							{ textDocument: { uri } },
							token,
						)
						.catch(() => null)) as { resultId?: string; data?: number[] } | null;
					if (!result || !Array.isArray(result.data) || result.data.length === 0) continue;
					const data = new Uint32Array(result.data);
					const resultId = typeof result.resultId === 'string' ? result.resultId : null;
					semanticCache.set(model, { client, resultId, data });
					return resultId ? { resultId, data } : { data };
				}
				semanticCache.delete(model);
				return null;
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
				const uri = wfUriForModel(model);
				if (!uri) return null;
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('semanticTokensProvider'),
				);
				for (const client of clients) {
					const result = (await client
						.sendRequest<{ data?: number[] }>(
							'textDocument/semanticTokens/range',
							{ textDocument: { uri }, range: toLspRange(range) },
							token,
						)
						.catch(() => null)) as { data?: number[] } | null;
					if (!result || !Array.isArray(result.data) || result.data.length === 0) continue;
					return { data: new Uint32Array(result.data) };
				}
				return null;
			},
		});

		monaco.languages.registerInlayHintsProvider(languageId, {
			onDidChangeInlayHints: refreshChannel(monaco, 'inlay', languageId).onDidChange,
			async provideInlayHints(model, range, token) {
				const location = modelLocation(model);
				if (!location) return { hints: [], dispose() {} };
				const clients = clientsFor(model).filter((client) =>
					client.hasCapability('inlayHintProvider'),
				);
				if (clients.length === 0) return { hints: [], dispose() {} };
				const results = await Promise.all(
					clients.map(async (client) => {
						const result = (await client
							.sendRequest<RawInlayHint[]>(
								'textDocument/inlayHint',
								{
									textDocument: { uri: wfUriForModel(model) },
									range: toLspRange(range),
								},
								token,
							)
							.catch(() => null)) as RawInlayHint[] | null;
						return { client, result };
					}),
				);
				const hints: MonacoLanguagesNS.InlayHint[] = [];
				for (const { client, result } of results) {
					if (!Array.isArray(result)) continue;
					for (const raw of result) {
						const hint = convertInlayHint(monaco, location, model.getLanguageId(), client, raw);
						rawInlayHints.set(hint, {
							raw,
							client,
							location,
							languageId: model.getLanguageId(),
						});
						hints.push(hint);
					}
				}
				return { hints, dispose() {} };
			},
			async resolveInlayHint(hint, token) {
				const entry = rawInlayHints.get(hint);
				if (!entry) return hint;
				const resolved = (await entry.client
					.sendRequest<RawInlayHint>('textDocument/inlayHint/resolve', entry.raw, token)
					.catch(() => null)) as RawInlayHint | null;
				if (!resolved) return hint;
				const converted = convertInlayHint(
					monaco,
					entry.location,
					entry.languageId,
					entry.client,
					resolved,
				);
				rawInlayHints.set(converted, { ...entry, raw: resolved });
				return converted;
			},
		});
	}
}

function clientsForModelPath(conn: string, languageId: string, path: string): LspClient[] {
	return findLspClients(conn, languageId, path).filter((client) => client.isInitialized());
}
