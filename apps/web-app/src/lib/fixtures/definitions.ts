/**
 * Node / trigger template records, drafts and version snapshots used by the
 * definition editing surface. Records carry both the library fields the
 * browse view reads and the stored `definition` the editor loads.
 */

import { FIXTURE_EPOCH } from './clock';

export interface TemplateRecord {
	id: string;
	name: string;
	kind: 'node' | 'trigger';
	category: string;
	description: string;
	usage_count: number;
	tags: string[];
	enabled: boolean;
	is_public: boolean;
	is_system: boolean;
	/** Node templates expose the builtin/plugin node kind to the add-node drawer. */
	node_type?: string;
	definition: Record<string, unknown>;
	updated_at: number;
}

export interface TemplateDraftRecord {
	id: string;
	name: string;
	definition_id: string;
	updated_at: number;
	definition: Record<string, unknown>;
	issues: Array<{ field: string; message: string }>;
}

export interface TemplateVersionRecord {
	version: string;
	name: string;
	created_at: number;
	metadata: { author: string };
	definition: Record<string, unknown>;
}

export const nodeTemplateRecords: TemplateRecord[] = [
	{
		id: 'tpl-node-http',
		name: 'HTTP Request',
		kind: 'node',
		category: 'network',
		description: 'Call an allow-listed HTTP endpoint and expose the response body.',
		usage_count: 42,
		tags: ['http', 'network'],
		enabled: true,
		is_public: true,
		is_system: false,
		node_type: 'STEP',
		updated_at: FIXTURE_EPOCH,
		definition: {
			id: 'tpl-node-http',
			name: 'HTTP Request',
			node_type: 'STEP',
			config: { method: 'GET', url: 'https://api.example.com/health', timeout_ms: 5000 },
		},
	},
	{
		id: 'tpl-node-script',
		name: 'Sandbox Script',
		kind: 'node',
		category: 'compute',
		description: 'Run a script inside the sandbox and capture stdout.',
		usage_count: 28,
		tags: ['script', 'sandbox'],
		enabled: true,
		is_public: true,
		is_system: false,
		node_type: 'SCRIPT',
		updated_at: FIXTURE_EPOCH,
		definition: {
			id: 'tpl-node-script',
			name: 'Sandbox Script',
			node_type: 'SCRIPT',
			config: { runtime: 'bash', script: 'echo hello' },
		},
	},
	{
		id: 'tpl-node-approval',
		name: 'Approval Gate',
		kind: 'node',
		category: 'governance',
		description: 'Pause the run until a human approves the next step.',
		usage_count: 15,
		tags: ['approval'],
		enabled: true,
		is_public: false,
		is_system: true,
		node_type: 'DECISION',
		updated_at: FIXTURE_EPOCH,
		definition: {
			id: 'tpl-node-approval',
			name: 'Approval Gate',
			node_type: 'DECISION',
			config: { approvers: ['platform'], timeout_ms: 3_600_000 },
		},
	},
];

export const triggerTemplateRecords: TemplateRecord[] = [
	{
		id: 'tpl-trigger-schedule',
		name: 'Daily Schedule',
		kind: 'trigger',
		category: 'schedule',
		description: 'Start a run on a fixed daily schedule.',
		usage_count: 36,
		tags: ['cron', 'schedule'],
		enabled: true,
		is_public: true,
		is_system: false,
		updated_at: FIXTURE_EPOCH,
		definition: {
			id: 'tpl-trigger-schedule',
			name: 'Daily Schedule',
			producer: {
				kind: 'schedule',
				spec: {
					cron: '0 2 * * *',
					tz: 'UTC',
					target: { kind: 'create', workflow_id: 'release-train' },
					misfire: 'fire_once',
					enabled: true,
				},
			},
			condition: { event_type: 'NODE_CUSTOM_EVENT', event_name: 'Daily Schedule' },
			action_config: { action_type: 'execute_workflow', workflow_id: 'release-train' },
		},
	},
	{
		id: 'tpl-trigger-webhook',
		name: 'Webhook',
		kind: 'trigger',
		category: 'event',
		description: 'Start a run when an inbound webhook is received.',
		usage_count: 24,
		tags: ['webhook', 'event'],
		enabled: true,
		is_public: true,
		is_system: false,
		updated_at: FIXTURE_EPOCH,
		definition: {
			id: 'tpl-trigger-webhook',
			name: 'Webhook',
			producer: {
				kind: 'webhook',
				spec: {
					auth: { mode: 'token', token: 'preview-secret' },
					target: { kind: 'create', agent_id: 'triage-agent' },
				},
			},
			condition: { event_type: 'NODE_CUSTOM_EVENT', event_name: 'Webhook' },
			action_config: { action_type: 'execute_agent', agent_id: 'triage-agent' },
		},
	},
];

export const templateDraftRecords: Record<'node' | 'trigger', TemplateDraftRecord[]> = {
	node: [
		{
			id: 'draft-node-http-v2',
			name: 'HTTP Request (retry policy)',
			definition_id: 'tpl-node-http',
			updated_at: FIXTURE_EPOCH,
			definition: {
				id: 'tpl-node-http',
				name: 'HTTP Request (retry policy)',
				node_type: 'STEP',
				config: { method: 'GET', url: 'https://api.example.com/health', retries: 3 },
			},
			issues: [],
		},
	],
	trigger: [
		{
			id: 'draft-trigger-webhook-v2',
			name: 'Webhook (signature check)',
			definition_id: 'tpl-trigger-webhook',
			updated_at: FIXTURE_EPOCH,
			definition: {
				id: 'tpl-trigger-webhook',
				name: 'Webhook (signature check)',
				producer: {
					kind: 'webhook',
					spec: {
						auth: { mode: 'token', token: 'preview-secret' },
						target: { kind: 'create', agent_id: 'triage-agent' },
					},
				},
				condition: { event_type: 'NODE_CUSTOM_EVENT', event_name: 'Webhook (signature check)' },
				action_config: {
					action_type: 'execute_agent',
					agent_id: 'triage-agent',
					prompt: 'Summarize the deploy event',
				},
			},
			issues: [],
		},
	],
};

export const templateVersionRecords: Record<'node' | 'trigger', TemplateVersionRecord[]> = {
	node: [
		{
			version: '1.2.0',
			name: 'HTTP Request',
			created_at: FIXTURE_EPOCH,
			metadata: { author: 'platform' },
			definition: nodeTemplateRecords[0].definition,
		},
		{
			version: '1.1.0',
			name: 'HTTP Request',
			created_at: FIXTURE_EPOCH - 7 * 86_400_000,
			metadata: { author: 'platform' },
			definition: {
				id: 'tpl-node-http',
				name: 'HTTP Request',
				node_type: 'STEP',
				config: { method: 'GET', url: 'https://api.example.com/health' },
			},
		},
	],
	trigger: [
		{
			version: '1.0.0',
			name: 'Webhook',
			created_at: FIXTURE_EPOCH,
			metadata: { author: 'sre' },
			definition: triggerTemplateRecords[1].definition,
		},
	],
};
