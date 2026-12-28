import { message } from '#lib/i18n';
import type { IconName } from '#lib/ui/icons/paths';
import type { AppPath } from '#lib/utils/route';

export interface NavItem {
	href: AppPath;
	label: () => string;
	icon: IconName;
	description: () => string;
}

export interface NavGroup {
	id: string;
	label: () => string;
	items: NavItem[];
}

export const NAV_GROUPS: NavGroup[] = [
	{
		id: 'run',
		label: message('config.navigation.run'),
		items: [
			{
				href: '/chat',
				label: message('config.navigation.chat'),
				icon: 'sparkles',
				description: message('config.navigation.chatDescription'),
			},
			{
				href: '/executions',
				label: message('config.navigation.executions'),
				icon: 'activity',
				description: message('config.navigation.executionsDescription'),
			},
			{
				href: '/triggers',
				label: message('config.navigation.triggers'),
				icon: 'zap',
				description: message('config.navigation.triggersDescription'),
			},
			{
				href: '/dashboard',
				label: message('config.navigation.dashboard'),
				icon: 'gauge',
				description: message('config.navigation.dashboardDescription'),
			},
		],
	},
	{
		id: 'build',
		label: message('config.navigation.build'),
		items: [
			{
				href: '/templates',
				label: message('config.navigation.templates'),
				icon: 'template',
				description: message('config.navigation.templatesDescription'),
			},
			{
				href: '/rag',
				label: message('config.navigation.rag'),
				icon: 'layers',
				description: message('config.navigation.ragDescription'),
			},
			{
				href: '/resources',
				label: message('config.navigation.resources'),
				icon: 'cpu',
				description: message('config.navigation.resourcesDescription'),
			},
		],
	},
	{
		id: 'develop',
		label: message('config.navigation.develop'),
		items: [
			{
				href: '/ide',
				label: message('config.navigation.ide'),
				icon: 'code',
				description: message('config.navigation.ideDescription'),
			},
			{
				href: '/git',
				label: message('config.navigation.git'),
				icon: 'git-commit',
				description: message('config.navigation.gitDescription'),
			},
			{
				href: '/terminal',
				label: message('config.navigation.terminal'),
				icon: 'terminal',
				description: message('config.navigation.terminalDescription'),
			},
		],
	},
	{
		id: 'observe',
		label: message('config.navigation.observe'),
		items: [
			{
				href: '/checkpoints',
				label: message('config.navigation.checkpoints'),
				icon: 'archive',
				description: message('config.navigation.checkpointsDescription'),
			},
			{
				href: '/insights',
				label: message('config.navigation.insights'),
				icon: 'chart',
				description: message('config.navigation.insightsDescription'),
			},
			{
				href: '/directory-policies',
				label: message('config.navigation.directoryPolicies'),
				icon: 'archive',
				description: message('config.navigation.directoryPoliciesDescription'),
			},
			{
				href: '/events',
				label: message('config.navigation.events'),
				icon: 'radio',
				description: message('config.navigation.eventsDescription'),
			},
		],
	},
];

/** App-level entries rendered in the sidebar footer, outside any group. */
export const NAV_FOOTER: NavItem[] = [
	{
		href: '/settings',
		label: message('config.navigation.settings'),
		icon: 'sliders',
		description: message('config.navigation.settingsDescription'),
	},
];

export const NAV_ITEMS: NavItem[] = [...NAV_GROUPS.flatMap((group) => group.items), ...NAV_FOOTER];

export function findNavItem(href: string): NavItem | undefined {
	return NAV_ITEMS.find((item) => href === item.href || href.startsWith(`${item.href}/`));
}

export function navItemFor(pathname: string): NavItem | undefined {
	const match = NAV_ITEMS.filter(
		(item) => pathname === item.href || pathname.startsWith(`${item.href}/`),
	);
	return match.sort((a, b) => b.href.length - a.href.length)[0];
}
