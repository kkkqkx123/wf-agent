<script lang="ts">
	import TemplateEditPanel from '#lib/components/domain/TemplateEditPanel.svelte';
	import type { TemplateEditTab, TemplateKind } from '#lib/types/models';
	import type { TemplateEditController } from '#lib/templates/template-edit-session.svelte';

	interface Props {
		kind: TemplateKind;
		controller: TemplateEditController;
	}

	let { kind, controller }: Props = $props();

	// Stable callback so the panel registers its tab switcher once per mount
	// instead of on every prop re-evaluation.
	const registerTabSwitch = (switchTab: (tab: TemplateEditTab) => void) =>
		controller.registerTabSwitcher(switchTab);
</script>

<TemplateEditPanel
	{kind}
	tab={controller.editTab}
	isNew={false}
	validationState={controller.validationState}
	fields={controller.formFields}
	bind:formState={controller.formState}
	bind:editText={controller.editText}
	syntaxError={controller.syntaxError}
	serverIssues={controller.serverIssues}
	session={controller.session}
	store={controller.templateEditStore}
	draftBusy={controller.draftBusy}
	saveBusy={controller.saveBusy}
	graphRequest={controller.graphRequest}
	layoutId={controller.kind === 'workflow' && !controller.isNew
		? controller.routeIdParam
		: undefined}
	lockHolder={controller.lockHolder}
	canWrite={controller.canWrite}
	{registerTabSwitch}
	ontabchange={(next) => controller.applyEditTab(next)}
	onvalidate={() => void controller.runValidate()}
	onsave={() => void controller.runSave()}
	oncancel={() => controller.exitEdit()}
	onservercheck={() => void controller.runTemplateServerGate()}
	onmovenode={(id, position) => controller.handleTemplateMoveNode(id, position)}
	onmovenodes={(moves) => controller.handleTemplateMoveNodes(moves)}
	onaddnode={(position, nodeType, name, templateId) =>
		controller.handleTemplateAddNode(position, nodeType, name, templateId)}
	onconnect={(source, target) => controller.handleTemplateConnect(source, target)}
	ondeletenodes={(ids) => controller.handleTemplateDeleteNodes(ids)}
	ondeletegroups={(ids) => controller.handleTemplateDeleteGroups(ids)}
/>
