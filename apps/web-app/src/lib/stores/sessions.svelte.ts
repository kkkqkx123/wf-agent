import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import type { ResolvedPathname } from '$app/types';
import type { AgentLoop } from '#lib/types/models';
import { NEW_SESSION, SessionLocalState } from './session-local.svelte';
import { readBackgroundConnections, resolveDirectory } from '#lib/api/workspace';
import { SessionRemoteState } from './session-remote.svelte';

export { NEW_SESSION };

function byNewest(a: AgentLoop, b: AgentLoop): number {
	return a.startedAt < b.startedAt ? 1 : -1;
}

/**
 * The single session state shared by the sidebar, the chat column and the
 * command palette. Remote loop rows and stars come from the backend while
 * titles, recents and drafts are local conventions; navigation keeps the
 * address as the shared selection.
 */
class SessionStore {
	private readonly remote = new SessionRemoteState();
	private readonly local = new SessionLocalState();

	get list() {
		return this.remote.list;
	}

	get starredIds(): string[] {
		return this.remote.starredIds;
	}

	get sessions(): AgentLoop[] {
		return [...this.list.items].sort(byNewest);
	}

	/** Main plus background sessions, newest first. Drives the rail so parallel
	 * workspaces stay visible; per-session directories come from the registry. */
	get allSessions(): AgentLoop[] {
		const seen: string[] = [];
		const merged: AgentLoop[] = [];
		for (const item of [...this.list.items, ...this.remote.backgroundItems]) {
			if (seen.includes(item.id)) continue;
			seen.push(item.id);
			merged.push(item);
		}
		return merged.sort(byNewest);
	}

	/** Rows the sidebar lists, in the order the local state puts them in. */
	private rowsFor(ids: string[]): AgentLoop[] {
		const byId = new Map(this.allSessions.map((item) => [item.id, item]));
		return ids.map((id) => byId.get(id)).filter((item): item is AgentLoop => item !== undefined);
	}

	get starred(): AgentLoop[] {
		return this.rowsFor(this.starredIds).sort(byNewest);
	}

	get recent(): AgentLoop[] {
		return this.rowsFor(this.local.recentIds);
	}

	get draftIds(): string[] {
		return this.local.draftIds;
	}

	get drafts(): AgentLoop[] {
		return this.rowsFor(this.draftIds).sort(byNewest);
	}

	label(id: string): string {
		if (this.local.hasTitle(id)) return this.local.label(id);
		const row = this.list.items.find((item) => item.id === id);
		return row?.name || id;
	}

	/** Whether a display title was recorded for the session. */
	hasTitle(id: string): boolean {
		return this.local.hasTitle(id);
	}

	/** First user message names the session; a recorded title is never rewritten. */
	recordTitle(id: string, content: string): void {
		this.local.recordTitle(id, content);
	}

	/** Apply a server-confirmed title, upgrading the truncation placeholder. */
	applyTitle(id: string, title: string): void {
		this.local.applyTitle(id, title);
	}

	isStarred(id: string): boolean {
		return this.remote.isStarred(id);
	}

	touch(id: string): void {
		this.local.touch(id);
	}

	/**
	 * Open one session in the chat column. The address carries the selection, so
	 * the sidebar, the chat header and a shared link all land on the same session.
	 * The navigation is awaitable so a caller can wait for the address to
	 * carry the new selection before it starts a run against it.
	 */
	open(id: string): Promise<void> {
		this.touch(id);
		// The query preserves the resolved base path.

		return goto(`${resolve('/chat')}?id=${encodeURIComponent(id)}` as ResolvedPathname);
	}

	/** Leave any finished run behind and open a fresh draft. */
	startDraft(): void {
		void goto(resolve('/chat'));
	}

	draft(id: string): string {
		return this.local.draft(id);
	}

	setDraft(id: string, text: string): void {
		this.local.setDraft(id, text);
	}

	draftAttachments(id: string) {
		return this.local.draftAttachments(id);
	}

	setDraftAttachments(id: string, files: import('#lib/types/models').MessageAttachment[]): void {
		this.local.setDraftAttachments(id, files);
	}

	draftImages(id: string) {
		return this.local.draftImages(id);
	}

	setDraftImages(id: string, images: import('#lib/types/models').ImageAttachment[]): void {
		this.local.setDraftImages(id, images);
	}

	draftPastedParts(id: string) {
		return this.local.draftPastedParts(id);
	}

	setDraftPastedParts(id: string, parts: import('#lib/types/models').PastedPart[]): void {
		this.local.setDraftPastedParts(id, parts);
	}

	draftQueue(id: string): import('#lib/types/models').OutgoingMessage[] {
		return this.local.draftQueue(id);
	}

	setDraftQueue(id: string, messages: import('#lib/types/models').OutgoingMessage[]): void {
		this.local.setDraftQueue(id, messages);
	}

	clearDraftFiles(id: string): void {
		this.local.clearDraftFiles(id);
	}

	async refresh(): Promise<void> {
		let main = '';
		try {
			main = resolveDirectory() ?? '';
		} catch {
			main = '';
		}
		const backgrounds = readBackgroundConnections().filter((dir) => dir !== main);
		await this.remote.refresh();
		await this.remote.refreshBackground(backgrounds);
	}

	async refreshStars(): Promise<void> {
		await this.remote.refreshStars();
	}

	async toggleStar(id: string): Promise<void> {
		await this.remote.toggleStar(id);
	}
}

export const sessions = new SessionStore();
