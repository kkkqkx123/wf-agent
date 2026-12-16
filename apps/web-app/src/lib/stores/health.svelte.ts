import { browser } from '$app/env';
import { checkApiVersion, getHealth } from '#lib/services/events';

export type HealthStatus = 'checking' | 'online' | 'offline';

/**
 * Backend liveness shared by the status bar and any other chrome that needs
 * to distinguish "unreachable" from "no data". Polls slowly; the health
 * endpoint is cheap and the UI only needs eventual consistency.
 */
class HealthStore {
	status = $state<HealthStatus>('checking');
	checkedAt = $state<number | null>(null);
	versionMismatch = $state(false);

	private timer: ReturnType<typeof setInterval> | null = null;
	private started = false;

	start(): void {
		if (!browser || this.started) return;
		this.started = true;
		void this.check();
		this.timer = setInterval(() => void this.check(), 30_000);
		window.addEventListener('online', this.check);
		window.addEventListener('offline', this.check);
	}

	stop(): void {
		if (this.timer) clearInterval(this.timer);
		this.timer = null;
		this.started = false;
		if (browser) {
			window.removeEventListener('online', this.check);
			window.removeEventListener('offline', this.check);
		}
	}

	private check = async (): Promise<void> => {
		if (!browser) return;
		if (!navigator.onLine) {
			this.status = 'offline';
			this.checkedAt = Date.now();
			return;
		}
		const online = await getHealth();
		this.status = online ? 'online' : 'offline';
		this.checkedAt = Date.now();
		if (!online) {
			this.versionMismatch = false;
			return;
		}
		try {
			const versionOk = await checkApiVersion();
			this.versionMismatch = versionOk === false;
		} catch {
			this.versionMismatch = false;
		}
	};
}

export const health = new HealthStore();
