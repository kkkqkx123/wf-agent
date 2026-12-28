/**
 * Directory-policy fixtures: the read-only projections the backend serves
 * for the built-in plan policy and one plugin-declared report zone.
 */

export const directoryPolicies = [
	{
		id: 'plan',
		root: '.wf/plan',
		display_name: null,
		description: null,
		agent: 'read_write',
		script: 'read_write',
		human_editable: true,
		checkpoint_mode: 'tracked',
		checkpoint_ignore: ['.state/**'],
		conflict_mode: 'require_ack',
		naming: {
			file_template: '<session>.md',
			session_key_input: 'session_key',
			path_variable: 'plan_path',
			session_dir_variable: 'plan_session_dir',
		},
		source: 'builtin',
	},
	{
		id: 'reports',
		root: '.wf/reports',
		display_name: 'Reports',
		description: 'Generated report zone declared by the reporting plugin',
		agent: 'read',
		script: 'none',
		human_editable: false,
		checkpoint_mode: 'ignored',
		checkpoint_ignore: [],
		conflict_mode: 'inherit',
		naming: null,
		source: 'plugin',
	},
];
