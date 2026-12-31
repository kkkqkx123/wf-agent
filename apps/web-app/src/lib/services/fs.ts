import { client, directoryHeaders, request } from '#lib/api/client';
import { call, requireData } from '#lib/api/envelope';
import type { components } from '#lib/api/schema';

export type FsEntry = components['schemas']['FsEntryView'];
export type FsFileContent = components['schemas']['FsFileView'];
export type FsStat = components['schemas']['FsStatView'];

/**
 * Explicit directory for one filesystem call. Absent keeps the main
 * connection default, so single-workspace callers pass nothing.
 */
export interface FsScope {
	directory?: string;
}

/** Per-call directory header for the typed client; empty when unset. */
function dirHeaders(scope?: FsScope): { headers: Record<string, string> } | Record<string, never> {
	return directoryHeaders(scope?.directory);
}

export interface FsTreeEntry {
	path: string;
	is_dir: boolean;
	size: number;
}

export interface FsTreeResult {
	entries: FsTreeEntry[];
	truncated: boolean;
}

export async function listFsTree(
	base?: string,
	depth?: number,
	limit?: number,
	scope?: FsScope,
): Promise<FsTreeResult> {
	const data = await call<unknown>(
		client.GET('/api/v1/fs/tree', {
			params: { query: { path: base ?? '', depth, limit } },
			...dirHeaders(scope),
		}),
	);
	const value = requireData(data, 'FS tree') as {
		entries?: Array<Record<string, unknown>>;
		truncated?: boolean;
	};
	const entries = (Array.isArray(value.entries) ? value.entries : []).map((e) => ({
		path: String(e.path ?? ''),
		is_dir: Boolean(e.is_dir),
		size: Number(e.size ?? 0),
	}));
	return { entries, truncated: Boolean(value.truncated) };
}

export async function listFs(path?: string, scope?: FsScope): Promise<FsEntry[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/fs/list', {
			params: { query: { path: path ?? '' } },
			...dirHeaders(scope),
		}),
	);
	const rows = requireData(data, 'FS list') as FsEntry[];
	return Array.isArray(rows) ? rows : [];
}

export async function statFs(path: string, scope?: FsScope): Promise<FsStat> {
	const data = await call<unknown>(
		client.GET('/api/v1/fs/stat', { params: { query: { path } }, ...dirHeaders(scope) }),
	);
	return requireData(data, 'FS stat') as FsStat;
}

export async function readFsFile(path: string, scope?: FsScope): Promise<FsFileContent> {
	const data = await call<unknown>(
		client.GET('/api/v1/fs/content', {
			params: { query: { path } },
			...dirHeaders(scope),
		}),
	);
	return requireData(data, 'FS file') as FsFileContent;
}

export async function writeFsFile(
	path: string,
	content: string,
	expectedHash?: string,
	scope?: FsScope,
): Promise<FsFileContent> {
	const data = await call<unknown>(
		client.PUT('/api/v1/fs/content', {
			params: { query: { path } },
			body: { content, expected_hash: expectedHash ?? null },
			...dirHeaders(scope),
		}),
	);
	return requireData(data, 'FS write') as FsFileContent;
}

export async function createFsEntry(
	path: string,
	isDir: boolean,
	scope?: FsScope,
): Promise<FsEntry> {
	const data = await call<unknown>(
		client.POST('/api/v1/fs/entries', {
			body: { path, is_dir: isDir },
			...dirHeaders(scope),
		}),
	);
	return requireData(data, 'FS create') as FsEntry;
}

export async function deleteFsEntry(path: string, scope?: FsScope): Promise<void> {
	await call<unknown>(
		client.DELETE('/api/v1/fs/entries', {
			params: { query: { path } },
			...dirHeaders(scope),
		}),
	);
}

export async function renameFsEntry(from: string, to: string, scope?: FsScope): Promise<FsEntry> {
	const data = await call<unknown>(
		client.PATCH('/api/v1/fs/entries/move', {
			body: { from, to },
			...dirHeaders(scope),
		}),
	);
	return requireData(data, 'FS rename') as FsEntry;
}

export interface FsRawView {
	path: string;
	filename: string;
	mime: string;
	size: number;
	content_base64: string;
}

interface FsEnvelope<T> {
	success: boolean;
	data?: T;
	error?: { code?: string; message?: string };
}

async function fsEnvelope<T>(path: string, init: RequestInit, scope?: FsScope): Promise<T> {
	const method = (init.method ?? 'GET') as 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
	const body = init.body === undefined ? undefined : JSON.parse(String(init.body));
	const res = await request(method, path, { body, directory: scope?.directory });
	if (res.error) {
		const body = res.error as FsEnvelope<unknown> | null;
		throw new Error(body?.error?.message ?? `FS request failed (HTTP ${res.status})`);
	}
	const envelope = res.data as FsEnvelope<T> | null;
	if (!envelope?.success) {
		throw new Error(envelope?.error?.message ?? `FS request failed (HTTP ${res.status})`);
	}
	return requireData(envelope.data, 'FS response');
}

export async function copyFsEntry(from: string, to: string, scope?: FsScope): Promise<FsEntry> {
	return fsEnvelope<FsEntry>(
		'/api/v1/fs/entries/copy',
		{
			method: 'POST',
			body: JSON.stringify({ from, to }),
		},
		scope,
	);
}

export async function readFsRaw(path: string, scope?: FsScope): Promise<FsRawView> {
	const params = new URLSearchParams({ path });
	return fsEnvelope<FsRawView>(`/api/v1/fs/raw?${params.toString()}`, { method: 'GET' }, scope);
}

function bytesToBase64(bytes: Uint8Array): string {
	let binary = '';
	const chunk = 8192;
	for (let i = 0; i < bytes.length; i += chunk) {
		binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
	}
	return btoa(binary);
}

export async function blobToBase64(blob: Blob): Promise<string> {
	const buffer = await blob.arrayBuffer();
	return bytesToBase64(new Uint8Array(buffer));
}

export async function uploadFsFile(
	path: string,
	data: Blob,
	overwrite = false,
	scope?: FsScope,
): Promise<FsEntry> {
	const content_base64 = await blobToBase64(data);
	return fsEnvelope<FsEntry>(
		'/api/v1/fs/upload',
		{
			method: 'POST',
			body: JSON.stringify({ path, content_base64, overwrite }),
		},
		scope,
	);
}

export function base64ToBlob(contentBase64: string, mime: string): Blob {
	const binary = atob(contentBase64);
	const bytes = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i += 1) {
		bytes[i] = binary.charCodeAt(i);
	}
	return new Blob([bytes.buffer as ArrayBuffer], { type: mime || 'application/octet-stream' });
}

export function downloadFsBlob(filename: string, mime: string, contentBase64: string): void {
	const blob = base64ToBlob(contentBase64, mime);
	const url = URL.createObjectURL(blob);
	const anchor = document.createElement('a');
	anchor.href = url;
	anchor.download = filename;
	anchor.click();
	URL.revokeObjectURL(url);
}

export interface FsContentMatch {
	path: string;
	line: number;
	column: number | null;
	preview: string;
}

export interface FsContentResult {
	matches: FsContentMatch[];
	truncated: boolean;
}

export interface FsContentSearchOptions {
	path?: string;
	include?: string;
	caseSensitive?: boolean;
	regex?: boolean;
	wholeWord?: boolean;
	offset?: number;
	limit?: number;
	/** Explicit directory for this search. Defaults to the main connection. */
	directory?: string;
}

export async function searchFsContent(
	query: string,
	options?: FsContentSearchOptions,
): Promise<FsContentResult> {
	const needle = query.trim();
	if (!needle) return { matches: [], truncated: false };
	const data = await call<unknown>(
		client.GET('/api/v1/fs/search', {
			params: {
				query: {
					query: needle,
					path: options?.path ?? '',
					include: options?.include,
					case_sensitive: options?.caseSensitive,
					regex: options?.regex,
					whole_word: options?.wholeWord,
					offset: options?.offset,
					limit: options?.limit ?? 100,
				},
			},
			...dirHeaders(options?.directory ? { directory: options.directory } : undefined),
		}),
	);
	const value = requireData(data, 'FS search') as {
		matches?: Array<Record<string, unknown>>;
		truncated?: boolean;
	};
	const matches = (Array.isArray(value.matches) ? value.matches : []).map((m) => ({
		path: String(m.path ?? ''),
		line: Number(m.line ?? 1),
		column: typeof m.column === 'number' ? (m.column as number) : null,
		preview: String(m.preview ?? ''),
	}));
	return { matches, truncated: Boolean(value.truncated) };
}

export interface FsReplaceOptions {
	path?: string;
	include?: string;
	caseSensitive?: boolean;
	regex?: boolean;
	wholeWord?: boolean;
	dryRun?: boolean;
	targetLine?: number;
	targetColumn?: number;
	/** Explicit directory for this replace. Defaults to the main connection. */
	directory?: string;
}

export interface FsReplaceFile {
	path: string;
	replacements: number;
	hash: string;
}

export interface FsReplaceSkipped {
	path: string;
	reason: string;
}

export interface FsReplaceResult {
	files: FsReplaceFile[];
	skipped: FsReplaceSkipped[];
	total: number;
}

/** Replace matched text across workspace files (or a single file via `path`).
 * Matching mirrors search flags. Set `dryRun` to preview counts without writing. */
export async function replaceFsContent(
	query: string,
	replacement: string,
	options?: FsReplaceOptions,
): Promise<FsReplaceResult> {
	const data = await call<unknown>(
		client.POST('/api/v1/fs/replace', {
			body: {
				query,
				replacement,
				path: options?.path ?? '',
				include: options?.include,
				case_sensitive: options?.caseSensitive ?? false,
				regex: options?.regex ?? false,
				whole_word: options?.wholeWord ?? false,
				dry_run: options?.dryRun ?? false,
				target_line: options?.targetLine ?? null,
				target_column: options?.targetColumn ?? null,
			},
			...dirHeaders(options?.directory ? { directory: options.directory } : undefined),
		}),
	);
	const value = requireData(data, 'FS replace') as {
		files?: Array<Record<string, unknown>>;
		skipped?: Array<Record<string, unknown>>;
		total?: number;
	};
	return {
		files: (Array.isArray(value.files) ? value.files : []).map((f) => ({
			path: String(f.path ?? ''),
			replacements: Number(f.replacements ?? 0),
			hash: String(f.hash ?? ''),
		})),
		skipped: (Array.isArray(value.skipped) ? value.skipped : []).map((s) => ({
			path: String(s.path ?? ''),
			reason: String(s.reason ?? ''),
		})),
		total: Number(value.total ?? 0),
	};
}

/** Filename-to-language table for files whose extension is absent or generic. */
const LANGUAGE_BY_FILENAME: Record<string, string> = {
	dockerfile: 'dockerfile',
	containerfile: 'dockerfile',
	makefile: 'makefile',
	gnumakefile: 'makefile',
	bsdmakefile: 'makefile',
	'cmakelists.txt': 'cmake',
	'.bashrc': 'shell',
	'.bash_profile': 'shell',
	'.zshrc': 'shell',
	'.zprofile': 'shell',
	'.profile': 'shell',
	jakefile: 'javascript',
};

/** Extension-to-Monaco-language-id table; ids match the registered grammars. */
const LANGUAGE_BY_EXTENSION: Record<string, string> = {
	ts: 'typescript',
	mts: 'typescript',
	cts: 'typescript',
	tsx: 'typescriptreact',
	js: 'javascript',
	mjs: 'javascript',
	cjs: 'javascript',
	es6: 'javascript',
	jsx: 'javascriptreact',
	vue: 'vue',
	svelte: 'svelte',
	json: 'json',
	jsonc: 'json',
	json5: 'json',
	rs: 'rust',
	rlib: 'rust',
	py: 'python',
	pyi: 'python',
	pyw: 'python',
	go: 'go',
	toml: 'toml',
	yaml: 'yaml',
	yml: 'yaml',
	md: 'markdown',
	markdown: 'markdown',
	mdown: 'markdown',
	mkd: 'markdown',
	mdx: 'mdx',
	html: 'html',
	htm: 'html',
	shtml: 'html',
	xhtml: 'html',
	css: 'css',
	scss: 'scss',
	less: 'less',
	sh: 'shell',
	bash: 'shell',
	zsh: 'shell',
	ksh: 'shell',
	sql: 'sql',
	mysql: 'mysql',
	pgsql: 'pgsql',
	xml: 'xml',
	svg: 'xml',
	xsl: 'xml',
	xslt: 'xml',
	xsd: 'xml',
	plist: 'xml',
	csproj: 'xml',
	xaml: 'xml',
	c: 'c',
	h: 'c',
	cpp: 'cpp',
	cc: 'cpp',
	cxx: 'cpp',
	hpp: 'cpp',
	hh: 'cpp',
	hxx: 'cpp',
	cs: 'csharp',
	csx: 'csharp',
	java: 'java',
	jav: 'java',
	kt: 'kotlin',
	kts: 'kotlin',
	swift: 'swift',
	php: 'php',
	phtml: 'php',
	rb: 'ruby',
	gemspec: 'ruby',
	lua: 'lua',
	pl: 'perl',
	pm: 'perl',
	r: 'r',
	scala: 'scala',
	sc: 'scala',
	sbt: 'scala',
	dart: 'dart',
	ex: 'elixir',
	exs: 'elixir',
	clj: 'clojure',
	cljs: 'clojure',
	cljc: 'clojure',
	edn: 'clojure',
	fs: 'fsharp',
	fsi: 'fsharp',
	fsx: 'fsharp',
	proto: 'proto',
	graphql: 'graphql',
	gql: 'graphql',
	tf: 'hcl',
	tfvars: 'hcl',
	hcl: 'hcl',
	ini: 'ini',
	properties: 'ini',
	gitconfig: 'ini',
	bat: 'bat',
	cmd: 'bat',
	ps1: 'powershell',
	psm1: 'powershell',
	psd1: 'powershell',
	m: 'objective-c',
	vb: 'vb',
	mk: 'makefile',
	cmake: 'cmake',
};

export function languageForPath(path: string): string {
	const lower = path.toLowerCase();
	const slash = lower.lastIndexOf('/');
	const base = slash >= 0 ? lower.slice(slash + 1) : lower;
	const byName = LANGUAGE_BY_FILENAME[base];
	if (byName) return byName;
	const dot = base.lastIndexOf('.');
	if (dot < 0) return 'plaintext';
	return LANGUAGE_BY_EXTENSION[base.slice(dot + 1)] ?? 'plaintext';
}
