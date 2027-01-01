import type { ModelProfile, Provider, Script, Skill, Tool } from '#lib/types/models';
import { minutesAgo } from './clock';

export const modelProfiles: ModelProfile[] = [
	{
		id: 'prof-release',
		name: 'Release Default',
		provider: 'openai',
		model: 'gpt-4o-mini',
		isDefault: true,
	},
	{
		id: 'prof-reasoning',
		name: 'Deep Reasoning',
		provider: 'anthropic',
		model: 'claude-sonnet',
		isDefault: false,
	},
	{
		id: 'prof-bulk',
		name: 'Bulk Summarise',
		provider: 'openai',
		model: 'gpt-4o-mini',
		isDefault: false,
	},
	{
		id: 'prof-local',
		name: 'Local Fallback',
		provider: 'ollama',
		model: 'qwen2.5-coder',
		isDefault: false,
	},
	{
		id: 'prof-legacy',
		name: 'Legacy Eval',
		provider: 'openai',
		model: 'gpt-4-turbo',
		isDefault: false,
	},
	{
		id: 'prof-canary',
		name: 'Canary Profile',
		provider: 'azure-openai',
		model: 'gpt-4o',
		isDefault: false,
	},
];

export const providers: Provider[] = [
	{
		id: 'openai',
		name: 'OpenAI',
		baseUrl: 'https://api.openai.com/v1',
		discoveryKind: 'models_endpoint',
	},
	{
		id: 'anthropic',
		name: 'Anthropic',
		baseUrl: 'https://api.anthropic.com',
		discoveryKind: 'models_endpoint',
	},
	{
		id: 'azure-openai',
		name: 'Azure OpenAI',
		baseUrl: 'https://wf.openai.azure.com',
		discoveryKind: 'disabled',
	},
	{
		id: 'ollama',
		name: 'Ollama',
		baseUrl: 'http://127.0.0.1:11434',
		discoveryKind: 'models_endpoint',
	},
];

export const tools: Tool[] = [
	{
		id: 'tool-shell',
		name: 'shell.exec',
		kind: 'bash',
		description: 'Run a shell command inside the sandbox.',
		enabled: true,
	},
	{
		id: 'tool-fs-read',
		name: 'fs.read',
		kind: 'file',
		description: 'Read a file with sandbox path validation.',
		enabled: true,
	},
	{
		id: 'tool-fs-write',
		name: 'fs.write',
		kind: 'file',
		description: 'Write a file and record a file checkpoint delta.',
		enabled: true,
	},
	{
		id: 'tool-grep',
		name: 'grep.search',
		kind: 'search',
		description: 'Search the workspace with a ripgrep style pattern.',
		enabled: true,
	},
	{
		id: 'tool-http',
		name: 'http.fetch',
		kind: 'network',
		description: 'Fetch an allow-listed URL with a size cap.',
		enabled: false,
	},
	{
		id: 'tool-approval',
		name: 'approval.request',
		kind: 'approval',
		description: 'Request human confirmation before a high risk step.',
		enabled: true,
	},
	{
		id: 'tool-mcp',
		name: 'mcp.invoke',
		kind: 'mcp',
		description: 'Invoke a tool exposed by a connected MCP server.',
		enabled: true,
	},
	{
		id: 'tool-vector',
		name: 'vector.query',
		kind: 'search',
		description: 'Query the workspace vector index for relevant passages.',
		enabled: false,
	},
];

export const scripts: Script[] = [
	{
		id: 'script-verify',
		name: 'checkpoint-verify.sh',
		language: 'bash',
		enabled: true,
		updatedAt: minutesAgo(3),
	},
	{
		id: 'script-seed',
		name: 'seed-fixtures.py',
		language: 'python',
		enabled: true,
		updatedAt: minutesAgo(240),
	},
	{
		id: 'script-bench',
		name: 'bench-restore.sh',
		language: 'bash',
		enabled: true,
		updatedAt: minutesAgo(900),
	},
	{
		id: 'script-migrate',
		name: 'migrate-store.lua',
		language: 'lua',
		enabled: false,
		updatedAt: minutesAgo(2600),
	},
	{
		id: 'script-report',
		name: 'weekly-report.py',
		language: 'python',
		enabled: true,
		updatedAt: minutesAgo(1100),
	},
];

export const skills: Skill[] = [
	{
		id: 'skill-review',
		name: 'code-review',
		description: 'Structured review checklist for large diffs.',
		enabled: true,
		version: '1.4.0',
	},
	{
		id: 'skill-debug',
		name: 'flaky-test-triage',
		description: 'Isolate nondeterministic failures and propose stabilisation.',
		enabled: true,
		version: '0.9.2',
	},
	{
		id: 'skill-release',
		name: 'release-notes',
		description: 'Draft release notes from merged change entries.',
		enabled: true,
		version: '2.1.0',
	},
	{
		id: 'skill-audit',
		name: 'permission-audit',
		description: 'Audit tool permissions against the least privilege baseline.',
		enabled: false,
		version: '0.3.1',
	},
	{
		id: 'skill-migrate',
		name: 'storage-migration',
		description: 'Plan a zero downtime storage layout migration.',
		enabled: true,
		version: '1.0.3',
	},
];
