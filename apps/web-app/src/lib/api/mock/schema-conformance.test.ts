/**
 * Mock schema conformance guard (scoped supplement).
 *
 * Direction is mock-to-snapshot on routes the mock already registers:
 * every representative preview call must satisfy the success schema of the
 * matching snapshot operation. The mock intentionally covers only the
 * preview subset, so absence of a snapshot path in the mock is never a
 * failure here; uncovered snapshot paths are out of scope by design.
 * Service-to-mock presence stays owned by `coverage.test.ts`.
 */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { agentLoops } from '#lib/fixtures/agentLoops';
import { TREE_PREVIEW_SESSION_ID } from '#lib/fixtures/conversationTree';
import { executions } from '#lib/fixtures/executions';
import { workflows } from '#lib/fixtures/workflows';
import { registerAllRoutes } from './registry';
import { makeRouter, okEnvelope } from './router';

const SNAPSHOT = join(process.cwd(), '../../crates/app/wf-client/openapi.json');

type JsonSchema = Record<string, unknown> & {
	$ref?: string;
	type?: string | string[];
	nullable?: boolean;
	required?: string[];
	properties?: Record<string, JsonSchema>;
	items?: JsonSchema;
	oneOf?: JsonSchema[];
	anyOf?: JsonSchema[];
};

function componentsOf(spec: unknown): Record<string, JsonSchema> {
	const root = spec as { components?: { schemas?: Record<string, JsonSchema> } };
	return root.components?.schemas ?? {};
}

function resolveRef(schema: JsonSchema, components: Record<string, JsonSchema>): JsonSchema {
	let current = schema;
	for (let depth = 0; depth < 12; depth += 1) {
		const ref = current.$ref;
		if (typeof ref !== 'string') return current;
		const name = ref.split('/').pop() ?? '';
		const target = components[name];
		if (!target) return current;
		current = target;
	}
	return current;
}

function branchAllowsNull(branch: JsonSchema, components: Record<string, JsonSchema>): boolean {
	const resolved = resolveRef(branch, components);
	if (resolved.nullable === true) return true;
	if (resolved.type === 'null') return true;
	if (Array.isArray(resolved.type) && resolved.type.includes('null')) return true;
	return false;
}

function schemaAllowsNull(schema: JsonSchema, components: Record<string, JsonSchema>): boolean {
	if (branchAllowsNull(schema, components)) return true;
	for (const key of ['oneOf', 'anyOf'] as const) {
		const branches = schema[key];
		if (Array.isArray(branches) && branches.some((b) => branchAllowsNull(b, components))) {
			return true;
		}
	}
	return false;
}

function validate(
	value: unknown,
	rawSchema: JsonSchema,
	components: Record<string, JsonSchema>,
	trail: string,
): string[] {
	const schema = resolveRef(rawSchema, components);
	if (value === null || value === undefined) {
		if (value === null && schemaAllowsNull(schema, components)) return [];
		return [`${trail}: expected value but found ${value === null ? 'null' : 'missing'}`];
	}
	for (const key of ['oneOf', 'anyOf'] as const) {
		const branches = schema[key];
		if (Array.isArray(branches) && branches.length > 0) {
			const passed = branches.some(
				(branch) => validate(value, branch, components, trail).length === 0,
			);
			if (passed) return [];
			return [`${trail}: no variant matched`];
		}
	}
	if (Array.isArray(schema.type)) {
		const matched = schema.type.some((name) => {
			if (name === 'null') return value === null;
			return (
				validate(value, { ...schema, type: name } as JsonSchema, components, trail).length ===
				0
			);
		});
		return matched ? [] : [`${trail}: expected one of ${(schema.type as string[]).join('|')}`];
	}
	switch (schema.type) {
		case 'null':
			return value === null ? [] : [`${trail}: expected null`];
		case 'boolean':
			return typeof value === 'boolean' ? [] : [`${trail}: expected boolean`];
		case 'string':
			return typeof value === 'string' ? [] : [`${trail}: expected string`];
		case 'integer':
			return typeof value === 'number' && Number.isInteger(value)
				? []
				: [`${trail}: expected integer`];
		case 'number':
			return typeof value === 'number' && Number.isFinite(value)
				? []
				: [`${trail}: expected number`];
		case 'array': {
			if (!Array.isArray(value)) return [`${trail}: expected array`];
			const itemSchema = (schema.items ?? {}) as JsonSchema;
			const errors: string[] = [];
			value.forEach((entry, index) => {
				errors.push(...validate(entry, itemSchema, components, `${trail}[${index}]`));
			});
			return errors;
		}
		case 'object':
		case undefined: {
			const required = Array.isArray(schema.required) ? schema.required : [];
			const properties = schema.properties ?? {};
			const hasShape =
				required.length > 0 ||
				Object.keys(properties).length > 0 ||
				schema.type === 'object';
			if (!hasShape) return [];
			if (typeof value !== 'object' || Array.isArray(value)) {
				return [`${trail}: expected object`];
			}
			const record = value as Record<string, unknown>;
			const errors: string[] = [];
			for (const key of required) {
				if (!(key in record)) errors.push(`${trail}.${key}: missing required field`);
			}
			for (const [key, prop] of Object.entries(properties)) {
				if (key in record) {
					errors.push(...validate(record[key], prop as JsonSchema, components, `${trail}.${key}`));
				}
			}
			return errors;
		}
		default:
			return [];
	}
}

interface Sample {
	method: string;
	path: string;
	query?: Record<string, unknown>;
}

function samples(): Sample[] {
	const workflowId = workflows[0]?.id ?? 'wf-release-train';
	const executionId = executions[0]?.id ?? 'exec-7f31c2a9';
	const loopId = agentLoops[0]?.id ?? 'loop-3c1f8ab2';
	const sessionId = TREE_PREVIEW_SESSION_ID;
	// One or more representative reads per registered mock domain, so a shape
	// regression in any fixture family fails here instead of drifting.
	return [
		{ method: 'GET', path: '/api/v1/workflows', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: `/api/v1/workflows/${workflowId}` },
		{ method: 'GET', path: `/api/v1/workflows/${workflowId}/graph` },
		{ method: 'GET', path: '/api/v1/workflows/drafts', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/agents/drafts', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: `/api/v1/executions/${executionId}/hierarchy` },
		{ method: 'GET', path: `/api/v1/executions/${executionId}/history` },
		{ method: 'GET', path: `/api/v1/executions/${executionId}/subtree` },
		{ method: 'GET', path: `/api/v1/executions/${executionId}/graph` },
		{ method: 'GET', path: `/api/v1/executions/${executionId}/nodes` },
		{ method: 'GET', path: '/api/v1/unified-executions', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/agent-loops', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/agent-loops/summaries', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: `/api/v1/agent-loops/${loopId}` },
		{ method: 'GET', path: `/api/v1/agent-loops/${loopId}/conversation`, query: { limit: 50 } },
		{ method: 'GET', path: `/api/v1/agent-loops/${loopId}/timeline` },
		{ method: 'GET', path: `/api/v1/agent-loops/${loopId}/variables` },
		{ method: 'GET', path: '/api/v1/checkpoints', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/agent-checkpoints/stats' },
		{ method: 'GET', path: '/api/v1/checkpoints/entities' },
		{ method: 'GET', path: `/api/v1/chat/sessions/${sessionId}` },
		{ method: 'GET', path: '/api/v1/chat/starters' },
		{ method: 'GET', path: '/api/v1/directory-policies' },
		{ method: 'GET', path: '/api/v1/file-checkpoint/changes' },
		{ method: 'GET', path: '/api/v1/file-checkpoint/approvals/pending' },
		{ method: 'GET', path: '/api/v1/file-checkpoint/partitions' },
		{ method: 'GET', path: '/api/v1/fs/tree' },
		{ method: 'GET', path: '/api/v1/fs/list', query: { path: '' } },
		{ method: 'GET', path: '/api/v1/git/status' },
		{ method: 'GET', path: '/api/v1/git/branches' },
		{ method: 'GET', path: '/api/v1/git/commits', query: { limit: 20 } },
		{ method: 'GET', path: '/api/v1/git/worktrees' },
		{ method: 'GET', path: '/api/v1/events', query: { limit: 50 } },
		{ method: 'GET', path: '/api/v1/dependencies/audit' },
		{ method: 'GET', path: '/api/v1/storage/stats' },
		{ method: 'GET', path: '/api/v1/analysis/stats' },
		{ method: 'GET', path: '/api/v1/system/integrations' },
		{ method: 'GET', path: '/health' },
		{ method: 'GET', path: '/api/v1/info' },
		{ method: 'GET', path: '/api/v1/preferences' },
		{ method: 'GET', path: '/api/v1/pty' },
		{ method: 'GET', path: '/api/v1/rag/stats' },
		{ method: 'GET', path: '/api/v1/rag/sources' },
		{ method: 'GET', path: '/api/v1/rag/diagnose' },
		{ method: 'GET', path: '/api/v1/llm/profiles' },
		{ method: 'GET', path: '/api/v1/llm/providers' },
		{ method: 'GET', path: '/api/v1/tools', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/scripts', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/skills' },
		{ method: 'GET', path: '/api/v1/llm/auth' },
		{ method: 'GET', path: '/api/v1/system/tasks' },
		{ method: 'GET', path: '/api/v1/server/status' },
		{ method: 'GET', path: '/api/v1/system/retention' },
		{ method: 'GET', path: '/api/v1/system/backends' },
		{ method: 'GET', path: '/api/v1/templates/library', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/templates/node', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/templates/trigger', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/trigger-executions', query: { limit: 50, offset: 0 } },
		{ method: 'GET', path: '/api/v1/trigger-executions/stats' },
	];
}

function templateMatches(template: string, concrete: string): boolean {
	const pattern = new RegExp(`^${template.replace(/\{[^}]+\}/g, '[^/]+')}$`);
	return pattern.test(concrete);
}

function successSchemaFor(
	spec: unknown,
	method: string,
	concretePath: string,
): JsonSchema | undefined {
	const root = spec as {
		paths?: Record<string, Record<string, { responses?: Record<string, unknown> }>>;
	};
	const paths = root.paths ?? {};
	const template = Object.keys(paths).find((key) => templateMatches(key, concretePath));
	if (!template) return undefined;
	const operation = paths[template][method.toLowerCase()];
	const response = operation?.responses?.['200'] as
		| { content?: Record<string, { schema?: JsonSchema }> }
		| undefined;
	return response?.content?.['application/json']?.schema;
}

describe('preview mock schema conformance', () => {
	it('serves snapshot-shaped envelopes on representative calls', () => {
		const spec = JSON.parse(readFileSync(SNAPSHOT, 'utf8')) as unknown;
		const components = componentsOf(spec);
		const router = makeRouter();
		registerAllRoutes(router);
		const failures: string[] = [];
		for (const sample of samples()) {
			const raw = router.dispatch(sample.method, sample.path, sample.query ?? {}, undefined);
			if (raw === undefined) {
				failures.push(`${sample.method} ${sample.path}: no mock route registered`);
				continue;
			}
			const marker = raw as { __mockError?: boolean; __mockRawText?: string };
			if (marker && (marker.__mockError === true || typeof marker.__mockRawText === 'string')) {
				failures.push(`${sample.method} ${sample.path}: sample hit an error/raw marker`);
				continue;
			}
			const envelope = (
				okEnvelope(raw) as { data?: { success?: boolean; data?: unknown; error?: unknown } }
			).data;
			const schema = successSchemaFor(spec, sample.method, sample.path);
			if (!schema) {
				failures.push(`${sample.method} ${sample.path}: no snapshot operation found`);
				continue;
			}
			const errors = validate(envelope, schema, components, `${sample.method} ${sample.path}`);
			for (const error of errors.slice(0, 8)) failures.push(error);
		}
		expect(failures, failures.join('\n')).toEqual([]);
	});
});
