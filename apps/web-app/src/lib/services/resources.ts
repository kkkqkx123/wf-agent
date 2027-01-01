import { client } from '#lib/api/client';
import { call, extractPage, requireData } from '#lib/api/envelope';
import type { PageResult } from '#lib/api/envelope';
import type {
	ModelProfile,
	PromoteReport,
	Provider,
	Tool,
	ToolRun,
	Script,
	Skill,
} from '#lib/types/models';
import { toPromoteReport } from '#lib/services/dependencies';

/**
 * DTO shapes are local interfaces — the backend schemas in schema.d.ts
 * are mostly `unknown` for response bodies, so we mirror the fields we
 * actually consume.
 */
interface LlmProfileDto {
	id?: string;
	name?: string;
	model?: string;
	provider_id?: string;
	provider?: string;
}

interface LlmProviderDto {
	id?: string;
	name?: string;
	base_url?: string;
	model_discovery?: unknown;
}

function discoveryKindOf(value: unknown): string {
	if (typeof value === 'string') return value;
	if (value !== null && typeof value === 'object') {
		const kind = (value as { kind?: unknown }).kind;
		if (typeof kind === 'string') return kind;
	}
	return 'unknown';
}

interface ToolDto {
	id?: string;
	name?: string;
	kind?: string;
	tool_type?: string;
	description?: string;
	enabled?: boolean;
	parameters?: ToolParameterSchemaDto | null;
}

interface ScriptDto {
	id?: string;
	name?: string;
	language?: string;
	enabled?: boolean;
	updated_at?: string;
}

interface SkillDto {
	id?: string;
	name?: string;
	description?: string;
	version?: string;
}

function toModelProfile(d: LlmProfileDto, defaultId: string | null): ModelProfile {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? '',
		provider: d.provider_id ?? d.provider ?? '',
		model: d.model ?? '',
		isDefault: defaultId !== null && (d.id ?? d.name ?? '') === defaultId,
	};
}

function toProvider(d: LlmProviderDto): Provider {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? d.id ?? '',
		baseUrl: d.base_url ?? '',
		discoveryKind: discoveryKindOf(d.model_discovery ?? null),
	};
}

function toTool(d: ToolDto): Tool {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? '',
		kind: d.tool_type ?? d.kind ?? '',
		description: d.description ?? '',
		enabled: d.enabled ?? false,
	};
}

export interface ToolPropertySchema {
	type: string;
	description?: string;
	enum?: unknown[];
	default?: unknown;
}

export interface ToolParameterSchema {
	type: string;
	properties: Record<string, ToolPropertySchema>;
	required: string[];
}

interface ToolParameterSchemaDto {
	type?: string;
	properties?: Record<
		string,
		{
			type?: string;
			description?: string;
			enum?: unknown[];
			default?: unknown;
		}
	>;
	required?: string[];
}

export interface ToolDetail extends Tool {
	parameters: ToolParameterSchema | null;
}

/** Full tool definition including its JSON parameter schema, if any. */
export async function getToolDetail(toolId: string): Promise<ToolDetail> {
	const data = await call<unknown>(
		client.GET('/api/v1/tools/{id}', {
			params: { path: { id: toolId } },
		}),
	);
	const detail = requireData(data, `Tool ${toolId} missing`);
	const record =
		detail && typeof detail === 'object'
			? (detail as ToolDto & Record<string, unknown>)
			: ({} as ToolDto);
	const rawSchema = record.parameters;
	const properties: Record<string, ToolPropertySchema> = {};
	if (rawSchema && typeof rawSchema === 'object' && rawSchema.properties) {
		for (const [key, prop] of Object.entries(rawSchema.properties)) {
			properties[key] = {
				type: typeof prop?.type === 'string' ? prop.type : 'string',
				description: typeof prop?.description === 'string' ? prop.description : undefined,
				enum: Array.isArray(prop?.enum) ? prop.enum : undefined,
				default: prop?.default,
			};
		}
	}
	return {
		...toTool(record),
		parameters:
			rawSchema && typeof rawSchema === 'object'
				? {
						type: typeof rawSchema.type === 'string' ? rawSchema.type : 'object',
						properties,
						required: Array.isArray(rawSchema.required) ? rawSchema.required.map(String) : [],
					}
				: null,
	};
}

function fieldText(value: unknown): string {
	if (typeof value === 'string') return value;
	if (typeof value === 'number' || typeof value === 'boolean') return String(value);
	if (value === undefined || value === null) return '';
	return JSON.stringify(value);
}

/** Flatten a parameter object into form strings using schema defaults. */
export function formFromToolParams(
	schema: ToolParameterSchema | null,
	params: Record<string, unknown>,
): Record<string, string> {
	const form: Record<string, string> = {};
	if (!schema) return form;
	for (const [key, prop] of Object.entries(schema.properties)) {
		if (params[key] !== undefined) {
			form[key] = fieldText(params[key]);
		} else if (prop.default !== undefined) {
			form[key] = fieldText(prop.default);
		} else {
			form[key] = '';
		}
	}
	return form;
}

function coerceField(type: string, text: string): unknown {
	const trimmed = text.trim();
	if (!trimmed) return trimmed;
	if (type === 'number' || type === 'integer') {
		const parsed = Number(trimmed);
		return Number.isNaN(parsed) ? trimmed : parsed;
	}
	if (type === 'boolean') {
		if (trimmed === 'true') return true;
		if (trimmed === 'false') return false;
		return trimmed;
	}
	if (type === 'object' || type === 'array' || trimmed.startsWith('{') || trimmed.startsWith('[')) {
		try {
			return JSON.parse(trimmed) as unknown;
		} catch {
			return trimmed;
		}
	}
	return text;
}

/** Merge form strings back into a parameter object with type coercion. */
export function formToToolParams(
	schema: ToolParameterSchema | null,
	form: Record<string, string>,
	base: Record<string, unknown>,
): Record<string, unknown> {
	const record: Record<string, unknown> = { ...base };
	if (!schema) return record;
	for (const [key, prop] of Object.entries(schema.properties)) {
		const text = (form[key] ?? '').trim();
		const required = schema.required.includes(key);
		if (!text && !required) {
			delete record[key];
			continue;
		}
		record[key] = coerceField(prop.type, form[key] ?? '');
	}
	return record;
}

function toScript(d: ScriptDto): Script {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? '',
		language: d.language ?? '',
		enabled: d.enabled ?? false,
		updatedAt: d.updated_at ?? '',
	};
}

function toSkill(d: SkillDto, enabled: boolean): Skill {
	return {
		id: d.id ?? d.name ?? '',
		name: d.name ?? '',
		description: d.description ?? '',
		enabled,
		version: d.version ?? '',
	};
}

/** Profiles paired with the server default id, which lives on its own route. */
export async function listModelProfiles(): Promise<ModelProfile[]> {
	const [data, defaultData] = await Promise.all([
		call<unknown>(client.GET('/api/v1/llm/profiles')),
		call<unknown>(client.GET('/api/v1/llm/profiles/default')).catch(() => null),
	]);
	requireData(data, 'Model profiles');
	const defaultId =
		defaultData && typeof defaultData === 'object'
			? String((defaultData as { id?: unknown }).id ?? '') || null
			: null;
	// llm/profiles wraps in PageView
	return extractPage<LlmProfileDto>(data).items.map((item) => toModelProfile(item, defaultId));
}

export async function listProviders(): Promise<Provider[]> {
	const data = await call<unknown>(client.GET('/api/v1/llm/providers'));
	requireData(data, 'Providers');
	// providers returns a bare array (envelope-unwrapped) or a page shell
	if (Array.isArray(data)) {
		return (data as LlmProviderDto[]).map(toProvider);
	}
	if (data && typeof data === 'object' && Array.isArray((data as { items?: unknown }).items)) {
		return ((data as { items: LlmProviderDto[] }).items ?? []).map(toProvider);
	}
	return [];
}

export interface ProviderModel {
	id: string;
	name?: string | null;
	context_window_size?: number | null;
	max_output_tokens?: number | null;
}

/** Unified model listing for one provider (cached, enriched by default). */
export async function listProviderModels(
	providerId: string,
	options?: { refresh?: boolean },
): Promise<ProviderModel[]> {
	const data = await call<unknown>(
		client.GET('/api/v1/llm/providers/{id}/models', {
			params: {
				path: { id: providerId },
				query: {
					refresh: options?.refresh ?? false,
				},
			},
		}),
	);
	requireData(data, `Models for provider ${providerId}`);
	if (Array.isArray(data)) {
		return data as ProviderModel[];
	}
	return [];
}

/** Unified model listing across all providers (failures omitted). */
export async function listAllModels(options?: {
	refresh?: boolean;
}): Promise<Record<string, ProviderModel[]>> {
	const data = await call<unknown>(
		client.GET('/api/v1/llm/models', {
			params: {
				query: {
					refresh: options?.refresh ?? false,
				},
			},
		}),
	);
	requireData(data, 'All models');
	if (data && typeof data === 'object' && !Array.isArray(data)) {
		return data as Record<string, ProviderModel[]>;
	}
	return {};
}

export async function listTools(params?: {
	limit?: number;
	offset?: number;
}): Promise<PageResult<Tool>> {
	const data = await call<unknown>(
		client.GET('/api/v1/tools', {
			params: { query: params ?? {} },
		}),
	);
	requireData(data, 'Tool list');
	const page = extractPage<ToolDto>(data);
	return { ...page, items: page.items.map(toTool) };
}

export async function listScripts(params?: {
	limit?: number;
	offset?: number;
}): Promise<PageResult<Script>> {
	const data = await call<unknown>(
		client.GET('/api/v1/scripts', {
			params: { query: params ?? {} },
		}),
	);
	requireData(data, 'Script list');
	const page = extractPage<ScriptDto>(data);
	return { ...page, items: page.items.map(toScript) };
}

export async function listSkills(): Promise<Skill[]> {
	const [data, enabledData] = await Promise.all([
		call<unknown>(client.GET('/api/v1/skills')),
		call<unknown>(client.GET('/api/v1/skills/enabled')).catch(() => null),
	]);
	requireData(data, 'Skill list');
	const enabledNames = new Set<string>();
	if (Array.isArray(enabledData)) {
		for (const row of enabledData as SkillDto[]) {
			if (row?.name) enabledNames.add(row.name);
		}
	}
	const items = Array.isArray(data)
		? (data as SkillDto[])
		: data && typeof data === 'object' && Array.isArray((data as { items?: unknown }).items)
			? ((data as { items: SkillDto[] }).items ?? [])
			: [];
	return items.map((item) => toSkill(item, item.name !== undefined && enabledNames.has(item.name)));
}

export async function setSkillEnabled(
	name: string,
	enabled: boolean,
): Promise<PromoteReport | null> {
	const init = { params: { path: { name } } };
	const data = await call<unknown>(
		enabled
			? client.POST('/api/v1/skills/{name}/enable', init)
			: client.POST('/api/v1/skills/{name}/disable', init),
	);
	return reportOrNull(data);
}

export async function setToolEnabled(
	toolId: string,
	enabled: boolean,
): Promise<PromoteReport | null> {
	const init = { params: { path: { id: toolId } } };
	const data = await call<unknown>(
		enabled
			? client.POST('/api/v1/tools/{id}/enable', init)
			: client.POST('/api/v1/tools/{id}/disable', init),
	);
	return reportOrNull(data);
}

/** Only a report-shaped response is surfaced; primitive or empty payloads
 * carry no impact information. */
function reportOrNull(data: unknown): PromoteReport | null {
	if (data === null || data === undefined || typeof data !== 'object') return null;
	const report = toPromoteReport(data);
	return report.resourceKind || report.dependents.length > 0 || report.errorCount > 0
		? report
		: null;
}

interface ToolRunDto {
	success?: boolean;
	result?: unknown;
	error?: string | null;
	execution_time?: number;
	retry_count?: number;
}

function toToolRun(d: ToolRunDto): ToolRun {
	return {
		success: d.success ?? false,
		output: d.result === undefined || d.result === null ? '' : JSON.stringify(d.result, null, 2),
		error: d.error ?? '',
		durationMs: d.execution_time ?? 0,
		retries: d.retry_count ?? 0,
	};
}

/** Reject reasons for a candidate parameter object; empty means valid. */
export async function validateToolParams(
	toolId: string,
	parameters: Record<string, unknown>,
): Promise<string[]> {
	const data = requireData(
		await call<{ errors?: string[] }>(
			client.POST('/api/v1/tools/validate-params', {
				body: { tool_id: toolId, parameters },
			}),
		),
		`Parameter validation missing for tool ${toolId}`,
	);
	return data.errors ?? [];
}

export async function executeTool(
	toolId: string,
	parameters: Record<string, unknown>,
): Promise<ToolRun> {
	// handle_execute_tool is one of the utoipa names shared by several routes.
	const data = requireData(
		await call<ToolRunDto>(
			client.POST('/api/v1/tools/execute', {
				body: { tool_id: toolId, parameters },
			}),
		),
		`Tool run missing for tool ${toolId}`,
	);
	return toToolRun(data);
}

export async function getSkillContent(name: string): Promise<string> {
	return requireData(
		await call<string>(
			client.GET('/api/v1/skills/{name}/content', {
				params: { path: { name } },
			}),
		),
		`Skill content missing for ${name}`,
	);
}
