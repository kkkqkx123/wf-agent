import { runAction } from '#lib/services/git';
import { live } from '#lib/stores/live.svelte';

export interface AskpassRequest {
	id: string;
	prompt: string;
	kind: string;
	directory: string;
}

class AskpassStore {
	requests = $state<AskpassRequest[]>([]);
	error = $state<string | null>(null);
	submitting = $state(false);

	private stop: (() => void) | null = null;

	get current(): AskpassRequest | null {
		return this.requests[0] ?? null;
	}

	start(): () => void {
		if (!this.stop) {
			this.stop = live.subscribe((event) => {
				if (event.type !== 'GIT_ASKPASS') return;
				let meta: {
					request_id?: unknown;
					prompt?: unknown;
					kind?: unknown;
					directory?: unknown;
				} = {};
				try {
					meta = JSON.parse(event.payload) as typeof meta;
				} catch {
					return;
				}
				const id = typeof meta.request_id === 'string' ? meta.request_id : '';
				const prompt = typeof meta.prompt === 'string' ? meta.prompt : '';
				if (!id || !prompt) return;
				if (this.requests.some((entry) => entry.id === id)) return;
				this.requests = [
					...this.requests,
					{
						id,
						prompt,
						kind: typeof meta.kind === 'string' ? meta.kind : 'text',
						directory: typeof meta.directory === 'string' ? meta.directory : '',
					},
				];
			});
		}
		const stop = this.stop;
		return () => {
			if (this.stop === stop) {
				stop?.();
				this.stop = null;
			}
		};
	}

	async respond(request: AskpassRequest, answer: string, cancel = false): Promise<void> {
		if (this.submitting) return;
		this.submitting = true;
		this.error = null;
		try {
			await runAction(
				'askpass.respond',
				{
					request_id: request.id,
					answer: cancel ? '' : answer,
					cancel: cancel ? 'true' : 'false',
				},
				undefined,
				request.directory || undefined,
			);
			this.requests = this.requests.filter((entry) => entry.id !== request.id);
		} catch (e) {
			this.error = e instanceof Error ? e.message : 'Failed to answer credential request';
		} finally {
			this.submitting = false;
		}
	}
}

export const askpass = new AskpassStore();
