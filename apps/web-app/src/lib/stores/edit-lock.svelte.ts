import { browser } from '$app/env';
import {
	acquireDefinitionLock,
	getDefinitionLock,
	heartbeatDefinitionLock,
	releaseDefinitionLock,
} from '#lib/services/definitions';
import { live } from '#lib/stores/live.svelte';
import { editClientIdentity } from '#lib/services/edit-client';
import type { DefinitionKind } from '#lib/types/models';

const HEARTBEAT_MS = 30_000;
/** Slow safety net for missed pushes; the live bus event is the primary trigger. */
const SAFETY_POLL_MS = 60_000;

/**
 * Single-writer editing lease for one definition. Identity is scoped to one
 * browser tab, the server-issued lease token stays in memory, and every write
 * passes the token and the revision explicitly. The store subscribes to the
 * shared control-plane live feed for lock transitions.
 */
export class EditLockStore {
	holderId = $state<string | null>(null);
	holderName = $state('');
	refreshError = $state<string | null>(null);
	releaseError = $state<string | null>(null);
	releasing = $state(false);
	/** An acquire request is in flight; writes wait until it settles. */
	acquiring = $state(false);
	/** A previously held lease changed hands or expired. Sticky until re-acquired or acknowledged. */
	lockLost = $state(false);
	lockLostBy = $state('');

	private kind: DefinitionKind;
	private definitionId = $state('');
	private clientId = $state('');
	private clientName = $state('');
	private leaseId = $state<string | null>(null);
	private acquireEpoch = 0;
	private heartbeatTimer: number | null = null;
	private pollTimer: number | null = null;
	private unsubscribeLive: (() => void) | null = null;
	private pagehideHandler: (() => void) | null = null;

	get held(): boolean {
		return this.holderId !== null && this.holderId === this.clientId && this.leaseId !== null;
	}

	get lockedByOther(): boolean {
		return this.holderId !== null && this.holderId !== this.clientId;
	}

	/** Poll or heartbeat failed: holder is stale, writes must wait. */
	get unknown(): boolean {
		return this.refreshError !== null;
	}

	get canWrite(): boolean {
		if (this.acquiring) return false;
		if (this.refreshError !== null) return false;
		return this.held;
	}

	get currentLeaseId(): string | null {
		return this.leaseId;
	}

	get displayHolder(): string {
		if (!this.holderId) return 'Unlocked';
		if (this.held) return 'You hold the lock';
		// Same tab identity without a lease token: a previous lease from this
		// tab is still active server-side (for example a reload that landed
		// before the release). It expires with its TTL; retrying the acquire
		// takes over once it is gone.
		if (this.holderId === this.clientId) {
			return `${this.holderName || this.holderId} (this tab's previous lease)`;
		}
		return this.holderName || this.holderId;
	}

	constructor(kind: DefinitionKind) {
		this.kind = kind;
		if (browser) {
			const identity = editClientIdentity();
			this.clientId = identity.clientId;
			this.clientName = identity.clientName;
		}
	}

	watch(definitionId: string): void {
		if (this.definitionId === definitionId && definitionId !== '') return;
		if (this.definitionId && this.leaseId) {
			void this.releaseAndDispose();
		} else {
			this.dispose();
		}
		this.definitionId = definitionId;
		this.holderId = null;
		this.holderName = '';
		this.leaseId = null;
		this.refreshError = null;
		this.releaseError = null;
		this.lockLost = false;
		this.lockLostBy = '';
		if (!definitionId || !browser) return;

		this.unsubscribeLive = live.subscribe((event) => {
			if (event.type !== 'DEFINITION_LOCK_CHANGED' || !this.definitionId) return;
			try {
				const meta = JSON.parse(event.payload || '{}') as {
					kind?: unknown;
					definition_id?: unknown;
				};
				if (meta.kind === this.kind && meta.definition_id === this.definitionId) {
					this.notifyRemoteHint(event.type);
				}
			} catch {
				// Malformed push payloads never trigger a refresh.
			}
		});
		this.pagehideHandler = () => {
			if (this.leaseId) void this.release({ keepalive: true });
		};
		window.addEventListener('pagehide', this.pagehideHandler);
		this.pollTimer = window.setInterval(() => {
			void this.refresh();
		}, SAFETY_POLL_MS);
		void this.refresh();
	}

	async acquire(): Promise<boolean> {
		if (!this.definitionId || !browser) return false;
		this.acquiring = true;
		this.acquireEpoch += 1;
		try {
			const lock = await acquireDefinitionLock(this.kind, this.definitionId, {
				ownerId: this.clientId,
				ownerName: this.clientName,
			});
			if (!lock.leaseId) throw new Error('Lock acquisition returned no lease token');
			const own = lock.ownerId === this.clientId;
			this.leaseId = own ? lock.leaseId : null;
			this.applyHolder(lock.ownerId, lock.ownerName, true);
			this.refreshError = null;
			this.releaseError = null;
			if (own) {
				this.lockLost = false;
				this.lockLostBy = '';
				this.startHeartbeat();
			}
			return own;
		} catch (e) {
			const message = e instanceof Error ? e.message : 'Lock failed.';
			this.acquiring = false;
			await this.refresh();
			// Refresh clears the error once it reads a holder; keep the acquire
			// failure visible so writes stay blocked with a meaningful reason.
			this.refreshError = message;
			return false;
		} finally {
			this.acquiring = false;
			this.acquireEpoch += 1;
		}
	}

	/** Release the server lease. Failures keep the token so a retry can finish. */
	async release(options: { keepalive?: boolean } = {}): Promise<boolean> {
		const leaseId = this.leaseId;
		const definitionId = this.definitionId;
		if (!definitionId || !leaseId) {
			this.holderId = null;
			this.holderName = '';
			this.releaseError = null;
			return true;
		}
		this.stopHeartbeat();
		this.releasing = true;
		try {
			await releaseDefinitionLock(this.kind, definitionId, leaseId, options);
			this.leaseId = null;
			this.releaseError = null;
			this.refreshError = null;
			this.holderId = null;
			this.holderName = '';
			return true;
		} catch (e) {
			this.releaseError = e instanceof Error ? e.message : 'Lock release failed.';
			return false;
		} finally {
			this.releasing = false;
		}
	}

	async retryRelease(): Promise<boolean> {
		if (!this.releaseError) return true;
		return this.releaseAndDispose();
	}

	/** Stop timers and attempt a release when the owner leaves edit or unmounts. */
	async releaseAndDispose(): Promise<boolean> {
		this.stopTimersAndSubscriptions();
		const ok = await this.release();
		if (ok) this.definitionId = '';
		return ok;
	}

	dispose(): void {
		this.stopHeartbeat();
		this.stopTimersAndSubscriptions();
		this.leaseId = null;
		this.definitionId = '';
	}

	/** Clear a recorded lease loss after the user acted on it. */
	acknowledgeLockLoss(): void {
		this.lockLost = false;
		this.lockLostBy = '';
	}

	notifyRemoteHint(_eventType?: string): void {
		void this.refresh();
	}

	refreshNow(): void {
		void this.refresh();
	}

	private stopTimersAndSubscriptions(): void {
		this.stopHeartbeat();
		if (this.pollTimer !== null) {
			window.clearInterval(this.pollTimer);
			this.pollTimer = null;
		}
		if (this.unsubscribeLive !== null) {
			this.unsubscribeLive();
			this.unsubscribeLive = null;
		}
		if (this.pagehideHandler !== null) {
			window.removeEventListener('pagehide', this.pagehideHandler);
			this.pagehideHandler = null;
		}
	}

	private async refresh(): Promise<void> {
		const definitionId = this.definitionId;
		if (!definitionId) return;
		const epoch = this.acquireEpoch;
		try {
			const lock = await getDefinitionLock(this.kind, definitionId);
			if (this.definitionId !== definitionId || this.acquiring || epoch !== this.acquireEpoch) {
				return;
			}
			const ownerId = lock?.ownerId ?? null;
			const ownerName = lock?.ownerName ?? '';
			if (this.leaseId && ownerId !== this.clientId) {
				this.markLeaseLost(ownerName);
			}
			this.applyHolder(ownerId, ownerName, false);
			this.refreshError = null;
		} catch (e) {
			if (this.definitionId !== definitionId || epoch !== this.acquireEpoch) return;
			this.refreshError = e instanceof Error ? e.message : 'Lock query failed.';
		}
	}

	private startHeartbeat(): void {
		this.stopHeartbeat();
		if (!browser) return;
		this.heartbeatTimer = window.setInterval(() => {
			const leaseId = this.leaseId;
			if (!this.definitionId || !leaseId) return;
			void heartbeatDefinitionLock(this.kind, this.definitionId, leaseId)
				.then((lock) => {
					if (this.leaseId !== leaseId) return;
					this.applyHolder(lock.ownerId, lock.ownerName, false);
				})
				.catch(() => {
					this.markLeaseLost('');
				});
		}, HEARTBEAT_MS);
	}

	private stopHeartbeat(): void {
		if (this.heartbeatTimer !== null) {
			window.clearInterval(this.heartbeatTimer);
			this.heartbeatTimer = null;
		}
	}

	private markLeaseLost(by: string): void {
		if (this.leaseId) {
			this.leaseId = null;
			this.lockLost = true;
			this.lockLostBy = by;
		}
		this.stopHeartbeat();
	}

	private applyHolder(ownerId: string | null, ownerName: string, fromAcquire: boolean): void {
		if (!fromAcquire && this.leaseId && ownerId !== this.clientId) {
			this.markLeaseLost(ownerName);
		}
		this.holderId = ownerId;
		this.holderName = ownerName;
	}
}
