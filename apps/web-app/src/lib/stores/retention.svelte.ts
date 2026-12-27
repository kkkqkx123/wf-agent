import {
	DEFAULT_RETENTION_SETTINGS,
	loadRetentionSettings,
	saveRetentionSettings,
	type RetentionSettings,
} from '#lib/services/retention';
import { errorMessage } from '#lib/utils/error';

/**
 * Editable session for the server-side retention policy. It mirrors the
 * behavior store's dirty/save model so retention edits join the same
 * unsaved-changes guard and the shared "save server preferences" action on
 * the settings page; the policy keeps its own API endpoints and semantics.
 */
class RetentionStore {
	settings = $state<RetentionSettings>(structuredClone(DEFAULT_RETENTION_SETTINGS));
	loaded = $state(false);
	saving = $state(false);
	error = $state<string | null>(null);
	private snapshot = $state('');

	get dirty(): boolean {
		// Not dirty until a load establishes the baseline, mirroring behavior.
		return this.loaded && JSON.stringify(this.settings) !== this.snapshot;
	}

	async load(): Promise<void> {
		const stored = await loadRetentionSettings();
		this.settings = stored;
		this.loaded = true;
		this.error = null;
		this.snapshot = JSON.stringify(this.settings);
	}

	async save(): Promise<void> {
		this.saving = true;
		try {
			this.settings = await saveRetentionSettings(this.settings);
			this.error = null;
			this.loaded = true;
			this.snapshot = JSON.stringify(this.settings);
		} catch (error) {
			this.error = errorMessage(error, 'Retention request failed');
		} finally {
			this.saving = false;
		}
	}
}

export const retention = new RetentionStore();
