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
	router.on('POST', '/api/v1/skills/{name}/enable', () => ({ ok: true }));
	router.on('POST', '/api/v1/skills/{name}/disable', () => ({ ok: true }));
	router.on('POST', '/api/v1/tools/{id}/enable', () => ({ ok: true }));
	router.on('POST', '/api/v1/tools/{id}/disable', () => ({ ok: true }));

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
		return `# ${skill?.name ?? params.name}\n\n${skill?.promptPreview ?? 'Preview skill instructions.'}\n`;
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
