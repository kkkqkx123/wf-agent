<script lang="ts">
	import { page } from '$app/state';
	import Sheet from '#lib/ui/components/Sheet.svelte';
	import ChatSessionList from '#lib/components/chat/ChatSessionList.svelte';
	import { sessions } from '#lib/stores/sessions.svelte';
	import { gotoWithParams } from '#lib/utils/route';
	import { t } from '#lib/i18n';

	interface Props {
		open: boolean;
	}

	let { open = $bindable(false) }: Props = $props();

	/** Selecting a session closes the sheet and moves the selection into the
	 * address, the same place the rail and deep links read it from. */
	async function selectSession(id: string): Promise<void> {
		open = false;
		sessions.touch(id);
		await gotoWithParams(page.url as unknown as URL, { id });
	}
</script>

<Sheet bind:open title={t('chat.sessionSheet.title')} side="left" width="18rem">
	<ChatSessionList onselect={(id) => void selectSession(id)} />
</Sheet>
