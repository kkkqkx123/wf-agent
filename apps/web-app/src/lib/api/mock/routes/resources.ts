/** Mock routes: LLM profiles, tools, scripts and skills. */

import { modelProfiles, providers, tools, scripts, skills } from '#lib/fixtures/resources';
import { authLoginState, authProviders } from '#lib/fixtures/system';
import { camelToSnakeDeep, pageView, type MockRouter } from '../router';

const toolParameters: Record<string, Record<string, unknown>> = {
	'tool-shell': {
		type: 'object',
		properties: {
			command: { type: 'string', description: 'Shell command to run' },
			timeout_ms: { type: 'number', description: 'Timeout in milliseconds', default: 30_000 },
		},
		required: ['command'],
	},
	'tool-fs-read': {
		type: 'object',
		properties: {
			path: { type: 'string', description: 'Workspace-relative path' },
		},
		required: ['path'],
	},
	'tool-http': {
		type: 'object',
		properties: {
			url: { type: 'string', description: 'Allow-listed URL' },
			method: { type: 'string', enum: ['GET', 'POST'], default: 'GET' },
		},
		required: ['url'],
	},
};

const providerModels: Record<string, { id: string; name: string }[]> = {
	openai: [{ id: 'gpt-4o-mini', name: 'GPT 4o Mini' }],
	anthropic: [{ id: 'claude-sonnet', name: 'Claude Sonnet' }],
	'azure-openai': [{ id: 'gpt-4o', name: 'GPT 4o' }],
	ollama: [{ id: 'qwen2.5-coder', name: 'Qwen Coder' }],
};

export function registerResources(router: MockRouter): void {
	// ---------- resources ----------
	router.on('GET', '/api/v1/llm/profiles', () => pageView(camelToSnakeDeep(modelProfiles)));
	router.on('GET', '/api/v1/llm/profiles/default', () => {
		const profile = modelProfiles.find((entry) => entry.isDefault);
		return profile ? camelToSnakeDeep(profile) : null;
	});
	router.on('GET', '/api/v1/llm/providers', () => camelToSnakeDeep(providers));
	router.on('GET', '/api/v1/llm/models', () => camelToSnakeDeep(providerModels));
	router.on('GET', '/api/v1/llm/providers/{id}/models', (params) =>
		camelToSnakeDeep(providerModels[(params as { id: string }).id] ?? []),
	);
	router.on('GET', '/api/v1/tools', (_p, query) =>
		pageView(camelToSnakeDeep(tools), +(query.limit ?? 50), +(query.offset ?? 0)),
	);
	router.on('GET', '/api/v1/scripts', (_p, query) =>
		pageView(camelToSnakeDeep(scripts), +(query.limit ?? 50), +(query.offset ?? 0)),
	);
	router.on('GET', '/api/v1/skills', () => camelToSnakeDeep(skills));
	router.on('GET', '/api/v1/skills/enabled', () =>
		camelToSnakeDeep(skills.filter((entry) => entry.enabled)),
	);
	router.on('POST', '/api/v1/skills/{name}/enable', () => ({ ok: true }));
	router.on('POST', '/api/v1/skills/{name}/disable', () => ({ ok: true }));
	router.on('POST', '/api/v1/tools/{id}/enable', () => ({ ok: true }));
	router.on('POST', '/api/v1/tools/{id}/disable', () => ({ ok: true }));

	// ---------- API debug console ----------
	// Preview data only shapes the panels: assertions are not evaluated here,
	// because the operator may type any expression and a fake verdict would
	// teach the wrong thing.
	router.on('POST', '/api/v1/llm/probe/run', (_params, _query, body) => {
		const row = (body ?? {}) as { asserts?: unknown };
		const asserts = Array.isArray(row.asserts) ? row.asserts.map(String) : [];
		return {
			verdict: asserts.length === 0 ? 'observed' : 'passed',
			model: 'gpt-4o-mini',
			base_url: 'https://api.openai.com/v1',
			request: {
				method: 'POST',
				url: 'https://api.openai.com/v1/chat/completions',
				headers: { 'content-type': 'application/json' },
				body: '{"model":"gpt-4o-mini","max_tokens":16}',
				masked_headers: ['authorization'],
			},
			response: {
				status: 200,
				status_text: 'OK',
				headers: { 'content-type': 'application/json', 'x-request-id': 'req-preview' },
				content_type: 'application/json',
				body: '{"id":"chatcmpl-preview","model":"gpt-4o-mini","choices":[{"index":0,"message":{"role":"assistant","content":"OK"}}],"usage":{"prompt_tokens":12,"completion_tokens":1,"total_tokens":13}}',
				body_bytes: 158,
				body_truncated: false,
				elapsed_ms: 412,
				ttft_ms: 186,
				stream_events: [],
			},
			asserts: asserts.map((expr) => ({ expr, passed: true })),
		};
	});
	router.on('POST', '/api/v1/llm/probe/batch', (_params, _query, body) => {
		const payload = (body ?? {}) as { matrix?: { models?: unknown } };
		const models = Array.isArray(payload.matrix?.models)
			? payload.matrix.models.map(String)
			: ['gpt-4o-mini'];
		const rows = models.map((model, index) => ({
			model,
			verdict: index === 0 ? 'passed' : 'failed',
			status: index === 0 ? 200 : 404,
			ttft_ms: 180 + index * 40,
			elapsed_ms: 410 + index * 90,
			failed_asserts: index === 0 ? [] : ['status == 200'],
			error: index === 0 ? undefined : 'model_not_found',
		}));
		return {
			rows,
			summary: {
				passed: rows.filter((row) => row.verdict === 'passed').length,
				failed: rows.filter((row) => row.verdict === 'failed').length,
				skipped: 0,
				total: rows.length,
			},
			truncated: false,
			note: 'only the first failing row keeps its raw response; concurrency 4',
		};
	});
	router.on('POST', '/api/v1/llm/probe/models', () => ({
		models: ['gpt-4o-mini', 'gpt-4o', 'o4-mini'],
		detected_by: 'data[*].id',
		request: {
			method: 'GET',
			url: 'https://api.openai.com/v1/models',
			headers: { authorization: '***' },
			masked_headers: ['authorization'],
		},
		response: {
			status: 200,
			status_text: 'OK',
			headers: { 'content-type': 'application/json' },
			content_type: 'application/json',
			body: '{"object":"list","data":[{"id":"gpt-4o-mini"},{"id":"gpt-4o"},{"id":"o4-mini"}]}',
			body_bytes: 92,
			body_truncated: false,
			elapsed_ms: 168,
			ttft_ms: 168,
			stream_events: [],
		},
	}));
	router.on('POST', '/api/v1/llm/probe/stream', () => ({ frame: 'done', verdict: 'observed' }));

	// ---------- tool detail / execution ----------
	router.on('GET', '/api/v1/tools/{id}', (params) => {
		const tool = tools.find((entry) => entry.id === params.id) ?? tools[0];
		return {
			...camelToSnakeDeep(tool),
			parameters: toolParameters[tool.id] ?? {
				type: 'object',
				properties: {},
				required: [],
			},
		};
	});
	router.on('POST', '/api/v1/tools/validate-params', () => ({ errors: [] }));
	router.on('POST', '/api/v1/tools/execute', (_p, _q, body) => {
		const row = (body ?? {}) as { tool_id?: unknown; parameters?: unknown };
		return {
			success: true,
			result: {
				tool_id: typeof row.tool_id === 'string' ? row.tool_id : '',
				parameters: row.parameters ?? {},
				preview: true,
			},
			error: null,
			execution_time: 42,
			retry_count: 0,
		};
	});

	// ---------- skill content ----------
	router.on('GET', '/api/v1/skills/{name}/content', (params) => {
		const skill = skills.find((entry) => entry.name === params.name || entry.id === params.name);
		return `# ${skill?.name ?? params.name}\n\n${skill?.description ?? 'Preview skill instructions.'}\n`;
	});

	// ---------- llm auth ----------
	router.on('GET', '/api/v1/llm/auth', () => authProviders);
	router.on('POST', '/api/v1/llm/auth/login', () => ({
		session_id: 'auth-preview-1',
		state: {
			Challenge: {
				events: [
					{
						Info: {
							message: 'Approve the login request in the preview flow',
							links: [{ url: 'https://example.com/auth', label: 'Open' }],
						},
					},
				],
			},
		},
	}));
	router.on('GET', '/api/v1/llm/auth/login/{id}', () => authLoginState);
	router.on('POST', '/api/v1/llm/auth/login/{id}/submit', () => authLoginState);
	router.on('POST', '/api/v1/llm/auth/login/{id}/cancel', () => ({}));
	router.on('POST', '/api/v1/llm/auth/logout', () => ({}));
}
