import { listAgentLoops } from '#lib/services/agent-loops';
import type { AgentLoop } from '#lib/types/models';
import { recordSessionDirectory } from '#lib/chat/session-directory';
import { resolveDirectory } from '#lib/api/client';
import { listFavorites, removeFavorite, setFavorite } from '#lib/services/favorites';
import { createCollection } from './collection.svelte';
import { toasts } from './toast.svelte';

const FAVORITE_KIND = 'agent_loop';

function errorMessage(e: unknown): string {
	return e instanceof Error ? e.message : String(e);
}

/** Remote session state: the loop registry collection and the star service. */
export class SessionRemoteState {
	list = createCollection(async (params) => {
		const page = await listAgentLoops(params);
		let directory: string | undefined;
		try {
			directory = resolveDirectory();
		} catch {
			directory = undefined;
		}
		for (const item of page.items) recordSessionDirectory(item.id, directory);
		return page;
	});

	/** First-page rows from background connections, merged with the main list for display. */
	backgroundItems = $state<AgentLoop[]>([]);
	backgroundLoading = $state(false);

	starredIds = $state<string[]>([]);
	private loadingStars = false;

	isStarred(id: string): boolean {
		return this.starredIds.includes(id);
	}

	async refresh(): Promise<void> {
		await Promise.all([this.list.reload(), this.refreshBackground(), this.refreshStars()]);
	}

	/**
	 * Fetch the first page of every background connection and remember each
	 * row's owning directory, so parallel sessions keep streaming after a
	 * main-connection switch. Main-list pagination stays untouched.
	 */
	async refreshBackground(directories?: string[]): Promise<void> {
		const dirs = (directories ?? []).filter((dir) => dir);
		if (dirs.length === 0) {
			this.backgroundItems = [];
			return;
		}
		this.backgroundLoading = true;
		try {
			const pages = await Promise.all(
				dirs.map((dir) => listAgentLoops({ limit: 50 }, dir).catch(() => null)),
			);
			const merged: AgentLoop[] = [];
			const seen: string[] = [];
			for (let index = 0; index < dirs.length; index += 1) {
				const directory = dirs[index] as string;
				const page = pages[index];
				if (!page) continue;
				for (const item of page.items) {
					if (seen.includes(item.id)) continue;
					seen.push(item.id);
					recordSessionDirectory(item.id, directory);
					merged.push(item);
				}
			}
			this.backgroundItems = merged;
		} finally {
			this.backgroundLoading = false;
		}
	}

	async refreshStars(): Promise<void> {
		if (this.loadingStars) return;
		this.loadingStars = true;
		try {
			const page = await listFavorites({ kind: FAVORITE_KIND, limit: 200 });
			this.starredIds = page.items.map((item) => item.id);
		} catch (e) {
			toasts.error(errorMessage(e));
		} finally {
			this.loadingStars = false;
		}
	}

	async toggleStar(id: string): Promise<void> {
		const starred = this.isStarred(id);
		this.starredIds = starred
			? this.starredIds.filter((entry) => entry !== id)
			: [...this.starredIds, id];
		try {
			if (starred) await removeFavorite(FAVORITE_KIND, id);
			else await setFavorite(FAVORITE_KIND, id, {});
		} catch (e) {
			this.starredIds = starred
				? [...this.starredIds, id]
				: this.starredIds.filter((entry) => entry !== id);
			toasts.error(errorMessage(e));
		}
	}
}
