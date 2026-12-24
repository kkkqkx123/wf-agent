/**
 * Editor-side model registry for the IDE.
 *
 * Mirrors the reference separation of models and editors: a model owns the
 * file content and is identified by a `file:///` URI, while the editor is a
 * transient view onto whichever model is active. Models and per-file view
 * states live here so the tab store (which knows tab lifetimes) and the
 * editor component (which knows the monaco runtime) share one source of
 * truth without importing each other.
 *
 * There is intentionally no size-based eviction: the tab store caps open
 * tabs, which bounds this registry, and a model is released only when its
 * tab closes, so an open file can never lose its model under pressure.
 */

type Monaco = typeof import('monaco-editor');
type MonacoEditorInstance = ReturnType<Monaco['editor']['create']>;
type MonacoModel = ReturnType<Monaco['editor']['createModel']>;
type MonacoDiffEditorInstance = ReturnType<Monaco['editor']['createDiffEditor']>;
type MonacoDiffViewState = NonNullable<ReturnType<MonacoDiffEditorInstance['saveViewState']>>;

export type MonacoViewState = NonNullable<ReturnType<MonacoEditorInstance['saveViewState']>>;

const models = new Map<string, MonacoModel>();
const viewStates = new Map<string, MonacoViewState>();

export function modelKeyFor(conn: string, path: string): string {
	return `ide:${conn}\n${path}`;
}

/**
 * View state is per editor instance, not per document: two panes showing the
 * same file keep independent cursor and scroll positions. The pane id is part
 * of the key, while content models stay shared by connection and path.
 */
export function viewStateKeyFor(conn: string, path: string, paneId: number): string {
	return `${modelKeyFor(conn, path)}::pane:${paneId}`;
}

/** Drop every pane's view state for one model key (used on file close and rename). */
function dropViewStatesForKey(modelKey: string): void {
	for (const entry of viewStates.keys()) {
		if (entry === modelKey || entry.startsWith(`${modelKey}::pane:`)) viewStates.delete(entry);
	}
}

/** Drop every pane's view state for a file (used on file close and rename). */
function dropViewStatesForPath(conn: string, path: string): void {
	dropViewStatesForKey(modelKeyFor(conn, path));
}

/** Remap every pane's view state from one file key to another on rename. */
function retargetViewStates(fromKey: string, toKey: string): void {
	const fromPrefix = `${fromKey}::pane:`;
	const toPrefix = `${toKey}::pane:`;
	const moved: Array<[string, MonacoViewState]> = [];
	for (const [key, state] of viewStates) {
		if (key.startsWith(fromPrefix)) {
			moved.push([`${toPrefix}${key.slice(fromPrefix.length)}`, state]);
		}
	}
	if (moved.length === 0) return;
	// Drop the old keys first so an overlapping target does not read stale state.
	for (const key of [...viewStates.keys()]) {
		if (key.startsWith(fromPrefix)) viewStates.delete(key);
	}
	for (const [key, state] of moved) viewStates.set(key, state);
}

export function fileUriForPath(
	monaco: Monaco,
	conn: string,
	path: string,
): ReturnType<Monaco['Uri']['parse']> {
	const encoded = path
		.split('/')
		.filter((segment) => segment.length > 0)
		.map((segment) => encodeURIComponent(segment))
		.join('/');
	const suffix = conn ? `?conn=${encodeURIComponent(conn)}` : '';
	return monaco.Uri.parse(`file:///ide/${encoded}${suffix}`);
}

/** Split a file URI back into connection and path. Inverse of uriForPath. */
export function connPathFromFileUri(resource: {
	scheme: string;
	path: string;
	query?: string;
}): { conn: string; path: string } | null {
	if (resource.scheme !== 'file') return null;
	const parts = resource.path
		.split('/')
		.filter(Boolean)
		.map((segment) => {
			try {
				return decodeURIComponent(segment);
			} catch {
				return segment;
			}
		});
	if (parts.length === 0 || parts[0] !== 'ide') return null;
	let conn: string;
	try {
		const query = new URLSearchParams(resource.query ?? '');
		conn = query.get('conn') ?? '';
	} catch {
		conn = '';
	}
	return { conn, path: parts.slice(1).join('/') };
}

/**
 * Return the cached model for `path`, creating it with a `file:///` URI on
 * first use. A cached model whose content drifted (external reload) is
 * synced to the store value; the caller restores the view state after.
 */
export function getOrCreateFileModel(
	monaco: Monaco,
	conn: string,
	path: string,
	value: string,
	language: string,
): MonacoModel {
	const key = modelKeyFor(conn, path);
	const hit = models.get(key);
	if (hit) {
		monaco.editor.setModelLanguage(hit, language);
		if (hit.getValue() !== value) hit.setValue(value);
		return hit;
	}
	const model = monaco.editor.createModel(value, language, fileUriForPath(monaco, conn, path));
	models.set(key, model);
	return model;
}

/**
 * Subscribers notified whenever a model is released (tab closed,
 * evicted, or shadowed by a rename). The LSP document sync hooks here
 * to send `didClose` without the editor models depending on it.
 */
export type FileModelReleaseListener = (conn: string, path: string) => void;
const releaseListeners = new Set<FileModelReleaseListener>();

export function onFileModelReleased(listener: FileModelReleaseListener): () => void {
	releaseListeners.add(listener);
	return () => {
		releaseListeners.delete(listener);
	};
}

/** Dispose the model and drop every pane's view state once no tab references `path`. */
export function releaseFileModel(conn: string, path: string): void {
	for (const listener of releaseListeners) {
		try {
			listener(conn, path);
		} catch {
			// Release listeners are observers; disposal must continue.
		}
	}
	const key = modelKeyFor(conn, path);
	dropViewStatesForPath(conn, path);
	const model = models.get(key);
	if (!model) return;
	models.delete(key);
	try {
		model.dispose();
	} catch {
		// Disposal is best-effort; the cache entry is already dropped.
	}
}

/**
 * Move a model entry across a rename. A shadowed target model is disposed
 * first so the moved model owns the target key, matching the tab store
 * which keeps the moved tab and drops the shadowed one. Keys already carry
 * the connection, so same-named files in other workspaces are untouched.
 */
export function retargetFileModel(fromKey: string, toKey: string): void {
	if (fromKey === toKey) return;
	// Compound pane keys map onto model keys with the registry prefix.
	const fromModelKey = `ide:${fromKey}`;
	const toModelKey = `ide:${toKey}`;
	dropViewStatesForKey(toModelKey);
	retargetViewStates(fromModelKey, toModelKey);
	const shadowed = models.get(toModelKey);
	const moved = models.get(fromModelKey);
	models.delete(fromModelKey);
	if (shadowed && shadowed !== moved) {
		try {
			shadowed.dispose();
		} catch {
			// Disposal is best-effort; the cache entry is already dropped.
		}
	}
	if (moved) models.set(toModelKey, moved);
}

/** Diff original-side model, keyed by diff tab key. The modified side
 * reuses the shared file model so edits stay on the same buffer the
 * file tab owns. */
export function diffOriginalKeyFor(diffKey: string): string {
	return `diff-orig:${diffKey}`;
}

export function getOrCreateDiffOriginalModel(
	monaco: Monaco,
	diffKey: string,
	value: string,
	language: string,
): MonacoModel {
	const key = diffOriginalKeyFor(diffKey);
	const hit = models.get(key);
	if (hit) {
		monaco.editor.setModelLanguage(hit, language);
		if (hit.getValue() !== value) hit.setValue(value);
		return hit;
	}
	const encoded = diffKey
		.split('/')
		.map((segment) => encodeURIComponent(segment))
		.join('/');
	const model = monaco.editor.createModel(
		value,
		language,
		monaco.Uri.parse(`diff-original:///${encoded}`),
	);
	models.set(key, model);
	return model;
}

/** Dispose the original-side model once its diff tab closes. */
export function releaseDiffOriginalModel(diffKey: string): void {
	const key = diffOriginalKeyFor(diffKey);
	viewStates.delete(key);
	const model = models.get(key);
	if (!model) return;
	models.delete(key);
	try {
		model.dispose();
	} catch {
		// Disposal is best-effort; the cache entry is already dropped.
	}
}

/** Remember the view state (cursor, scroll) of one file in one pane. */
export function stashViewState(
	conn: string,
	path: string,
	paneId: number,
	state: MonacoViewState | null,
): void {
	const key = viewStateKeyFor(conn, path, paneId);
	if (!state) {
		viewStates.delete(key);
		return;
	}
	viewStates.set(key, state);
}

/** Recall the stored view state of one file in one pane without consuming it. */
export function recallViewState(
	conn: string,
	path: string,
	paneId: number,
): MonacoViewState | undefined {
	return viewStates.get(viewStateKeyFor(conn, path, paneId));
}

const diffViewStates = new Map<string, MonacoDiffViewState>();

function diffViewStateKeyFor(diffKey: string, paneId: number): string {
	return `${diffKey}::pane:${paneId}`;
}

/** Remember a diff editor view state in one pane. Kept apart from file view
 * states: diff and file editors persist different shapes. */
export function stashDiffViewState(
	diffKey: string,
	paneId: number,
	state: MonacoDiffViewState | null,
): void {
	const key = diffViewStateKeyFor(diffKey, paneId);
	if (!state) {
		diffViewStates.delete(key);
		return;
	}
	diffViewStates.set(key, state);
}

/** Recall the stored diff editor view state of one pane without consuming it. */
export function recallDiffViewState(
	diffKey: string,
	paneId: number,
): MonacoDiffViewState | undefined {
	return diffViewStates.get(diffViewStateKeyFor(diffKey, paneId));
}

let workersReady = false;
let workersInflight: Promise<void> | null = null;

/**
 * Register Monaco web workers. Resolves in every case: worker failure only
 * costs local syntax and suggestion features, and a failed attempt stays
 * retryable because readiness is recorded on success only.
 */
export function ensureIdeWorkers(): Promise<void> {
	if (workersReady) return Promise.resolve();
	if (workersInflight) return workersInflight;
	const flag =
		typeof import.meta !== 'undefined'
			? (import.meta.env?.['VITE_MONACO_NO_WORKERS'] as string | undefined)
			: undefined;
	if (flag === '1') return Promise.resolve();
	workersInflight = (async () => {
		try {
			const [
				{ default: EditorWorker },
				{ default: TsWorker },
				{ default: CssWorker },
				{ default: HtmlWorker },
				{ default: JsonWorker },
			] = await Promise.all([
				import('monaco-editor/esm/vs/editor/editor.worker?worker'),
				import('monaco-editor/esm/vs/language/typescript/ts.worker?worker'),
				import('monaco-editor/esm/vs/language/css/css.worker?worker'),
				import('monaco-editor/esm/vs/language/html/html.worker?worker'),
				import('monaco-editor/esm/vs/language/json/json.worker?worker'),
			]);
			(
				globalThis as unknown as {
					MonacoEnvironment?: { getWorker(workerId: unknown, label: string): Worker };
				}
			).MonacoEnvironment = {
				getWorker(_workerId: unknown, label: string): Worker {
					if (label === 'json') return new JsonWorker();
					if (label === 'css' || label === 'scss' || label === 'less') return new CssWorker();
					if (label === 'html' || label === 'handlebars' || label === 'razor')
						return new HtmlWorker();
					if (label === 'typescript' || label === 'javascript') return new TsWorker();
					return new EditorWorker();
				},
			};
			workersReady = true;
		} catch {
			// Keep the no-worker path; the editor still opens with degraded
			// language features.
		} finally {
			workersInflight = null;
		}
	})();
	return workersInflight;
}

let preloadStarted = false;

/**
 * Warm the editor runtime during idle time after first paint so the first
 * file open never pays the module transform. Safe to call repeatedly; a
 * failed attempt resets and retries on the next call.
 */
export function preloadIdeEditor(): void {
	if (preloadStarted || typeof window === 'undefined') return;
	preloadStarted = true;
	void ensureIdeWorkers()
		.then(() => import('monaco-editor'))
		.catch(() => {
			preloadStarted = false;
		});
}
