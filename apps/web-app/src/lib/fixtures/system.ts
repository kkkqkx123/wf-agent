/**
 * System-domain fixtures: remote backends, deployment previews, retention
 * settings, LLM auth providers and cross-source search rows.
 */

import { FIXTURE_EPOCH } from './clock';
import { tools } from './resources';
import { templates } from './insights';
import { workflows } from './workflows';

export const backendsView = {
	source: 'server-config',
	backends: [
		{
			name: 'staging',
			url: 'https://staging.wf.example.com',
			entry: {
				host: 'staging.wf.example.com',
				username: 'deploy',
				port: 22,
				key_path: null,
				remote_dir: '/srv/wf-agent',
				server_port: 3000,
				local_port: 13000,
				jump_host: null,
				backup_directory: null,
				backup_interval_secs: null,
				backup_retention_count: null,
				backup_retention_days: null,
				backup_executions: [],
			},
			status: {
				reachable: true,
				latency_ms: 42,
				version: '1.0.0',
				api_version: 'v1',
			},
			tunnel: { running: true, interrupted_reason: null },
		},
		{
			name: 'edge',
			url: 'https://edge.wf.example.com',
			entry: {
				host: 'edge.wf.example.com',
				username: 'deploy',
				port: 22,
				key_path: null,
				remote_dir: '/srv/wf-agent',
				server_port: 3000,
				local_port: null,
				jump_host: null,
				backup_directory: null,
				backup_interval_secs: null,
				backup_retention_count: null,
				backup_retention_days: null,
				backup_executions: [],
			},
			status: {
				reachable: false,
				latency_ms: null,
				version: null,
				api_version: null,
			},
			tunnel: { running: false, interrupted_reason: 'connection refused' },
		},
	],
};

export const deployTarget = {
	os: 'linux',
	arch: 'x86_64',
	platform: 'linux-x86_64',
	home: '/home/wf',
	curl: true,
	wf_server_on_path: '/usr/local/bin/wf-server',
};

export const deployInstallation = {
	root: '/opt/wf',
	current: '/opt/wf/versions/1.0.0',
	version: '1.0.0',
	versions: ['1.0.0'],
	pid: 4242,
	running: true,
	healthy: true,
	dirs: ['bin', 'config', 'logs'],
	config_files: ['config/server.toml'],
	script_files: ['scripts/install.sh'],
};

export const deploySources = [
	{
		name: 'default',
		path: 'deploy/templates',
		config_files: ['server.toml'],
		script_files: ['install.sh'],
		problem: null,
	},
];

export const deployPlan = {
	plan_id: 'plan-preview-1',
	backend: 'staging',
	action: 'install',
	install_root: '/opt/wf',
	server_port: 8765,
	scope: 'full',
	source: 'deploy/templates',
	target: deployTarget,
	installation: deployInstallation,
	artifact: { kind: 'directory', source: 'deploy/templates', bytes: 4096, status: 'ready' },
	files: [{ path: 'wf-server', bytes: 2048, mode: '0755' }],
	steps: [
		{ id: 'upload', description: 'Upload the release bundle', command: 'scp bundle.tgz' },
		{ id: 'restart', description: 'Restart the service', command: 'systemctl restart wf' },
	],
	warnings: [],
	blocked: null,
};

export const deployProbe = {
	target: deployTarget,
	installation: deployInstallation,
	verdict: 'ready',
	checks: [
		{ id: 'curl', ok: true, detail: 'curl present' },
		{ id: 'disk', ok: true, detail: 'disk space sufficient' },
	],
	error: null,
};

export function deployJob(id = 'job-preview-1') {
	return {
		job_id: id,
		backend: 'staging',
		action: 'install',
		status: 'succeeded',
		total_steps: 2,
		current_step: null,
		cancel_requested: false,
		submitted_by: 'api-key',
		final_plan: deployPlan,
		steps: [
			{ id: 'upload', ok: true, exit_code: 0, stderr: null, stdout: 'uploaded' },
			{ id: 'restart', ok: true, exit_code: 0, stderr: null, stdout: 'restarted' },
		],
		outcome: {
			backend: 'staging',
			action: 'install',
			ok: true,
			install_root: '/opt/wf',
			version: '1.0.0',
			steps: [
				{ id: 'upload', ok: true, exit_code: 0, stderr: null, stdout: 'uploaded' },
				{ id: 'restart', ok: true, exit_code: 0, stderr: null, stdout: 'restarted' },
			],
			error: null,
			status: 'succeeded',
		},
		submitted_ms: FIXTURE_EPOCH - 60_000,
		finished_ms: FIXTURE_EPOCH,
	};
}

export const retentionSettings = {
	enabled: false,
	scan_interval_secs: 3600,
	batch_size: 200,
	dry_run: true,
	checkpoints: { max_age_days: 30, max_checkpoints: 50, protect_favorites: true },
	file_checkpoints: { history_max_age_days: 30, keep_recent_heads: 0 },
	executions: { history_retention_days: 180, keep_recent: 20, protect_running: true },
	tasks: { retention_days: 30, trigger_retention_days: 30 },
};

export const retentionReport = {
	scanned: 128,
	dry_run: true,
	checkpoints_removed: 4,
	file_histories_discarded: 2,
	executions_archived: 6,
	executions_deleted: 0,
	tasks_removed: 1,
	trigger_executions_removed: 3,
	failures: [],
};

export const authProviders = [
	{
		id: 'openai',
		display_name: 'OpenAI',
		method: 'api_key',
		login_label: null,
		is_subscription: false,
		has_credential: true,
	},
	{
		id: 'anthropic',
		display_name: 'Anthropic',
		method: 'oauth',
		login_label: 'Sign in with Claude',
		is_subscription: true,
		has_credential: false,
	},
];

export const authLoginState = {
	Completed: {
		events: [{ Progress: { message: 'Credential stored for the preview session' } }],
		provider_id: 'anthropic',
	},
};

export const searchHits = [
	...workflows.slice(0, 3).map((workflow) => ({
		id: workflow.id,
		type: 'workflow',
		label: workflow.name,
		description: workflow.description,
		matches: [workflow.category],
		execution_id: null,
		agent_loop_id: null,
	})),
	...templates.slice(0, 3).map((template) => ({
		id: template.id,
		type: 'template',
		label: template.name,
		description: template.description,
		matches: template.tags ?? [],
		execution_id: null,
		agent_loop_id: null,
	})),
];

export const mentionCandidates = [
	...workflows.slice(0, 4).map((workflow) => ({
		id: workflow.id,
		kind: 'workflow',
		label: workflow.name,
		description: workflow.description,
		value: `@workflow:${workflow.id}`,
		keywords: [workflow.name.toLowerCase(), workflow.category.toLowerCase()],
		data: { id: workflow.id },
	})),
	...tools.slice(0, 3).map((tool) => ({
		id: tool.id,
		kind: 'tool',
		label: tool.name,
		description: tool.description,
		value: `@tool:${tool.id}`,
		keywords: [tool.name.toLowerCase(), tool.kind.toLowerCase()],
		data: { id: tool.id },
	})),
];
