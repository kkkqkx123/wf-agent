<script lang="ts">
	import Card from '#lib/ui/components/Card.svelte';
	import { LIST_GRID } from '#lib/ui/components/variants';
	import Button from '#lib/ui/components/Button.svelte';
	import Switch from '#lib/ui/components/Switch.svelte';
	import EmptyState from '#lib/ui/components/EmptyState.svelte';
	import { t } from '#lib/i18n';
	import type { Skill } from '#lib/types/models';
	import { cn } from '#lib/ui/cn';

	interface Props {
		skills: Skill[];
		skillEnabled: Record<string, boolean>;
		ontoggle: (id: string, checked: boolean) => void;
		onview: (skill: Skill) => void;
	}

	let { skills, skillEnabled, ontoggle, onview }: Props = $props();
</script>

{#if skills.length === 0}
	<EmptyState
		icon="sparkles"
		title={t('page.resources.skills.noSkills')}
		description={t('page.resources.skills.noSkillsDesc')}
		class="surface"
	/>
{:else}
	<div class={LIST_GRID}>
		{#each skills as skill (skill.id)}
			<Card title={skill.name}>
				{#snippet actions()}
					<Switch
						checked={skillEnabled[skill.id] ?? false}
						label={t('page.resources.skills.enable', { name: skill.name })}
						hideLabel
						onchange={(checked) => ontoggle(skill.id, checked)}
					/>
				{/snippet}
				<p class="text-caption text-muted-foreground">
					{skill.description}
				</p>
				{#snippet footer()}
					<div class="flex items-center justify-between">
						<span
							class={cn(
								'tabular-nums',
								(skillEnabled[skill.id] ?? false) ? 'text-success' : 'text-muted-foreground',
							)}
						>
							{skill.version ? `v${skill.version}` : ''}
						</span>
						<Button variant="ghost" size="sm" onclick={() => onview(skill)}
							>{t('page.resources.skills.viewPrompt')}</Button
						>
					</div>
				{/snippet}
			</Card>
		{/each}
	</div>
{/if}
