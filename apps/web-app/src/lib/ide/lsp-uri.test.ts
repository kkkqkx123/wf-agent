import { describe, expect, it } from 'vitest';
import { isWfUri, relPathFromWfUri, wfUriForRelPath } from './lsp-uri';

describe('wfUriForRelPath', () => {
	it('encodes segments and keeps the workspace prefix', () => {
		expect(wfUriForRelPath('src/main.rs')).toBe('wf://work/src/main.rs');
		expect(wfUriForRelPath('src/my file.rs')).toBe('wf://work/src/my%20file.rs');
	});
});

describe('relPathFromWfUri', () => {
	it('round-trips relative paths', () => {
		expect(relPathFromWfUri(wfUriForRelPath('crates/app/lib.rs'))).toBe('crates/app/lib.rs');
		expect(relPathFromWfUri('wf://work/src/my%20file.rs')).toBe('src/my file.rs');
	});

	it('rejects foreign schemes and dotdot escapes', () => {
		expect(relPathFromWfUri('file:///etc/passwd')).toBeNull();
		expect(relPathFromWfUri('wf://work/../etc/passwd')).toBeNull();
		expect(relPathFromWfUri('wf://work/%2e%2e/etc/passwd')).toBeNull();
	});

	it('isWfUri only accepts the work scheme', () => {
		expect(isWfUri('wf://work/a.rs')).toBe(true);
		expect(isWfUri('file:///ide/a.rs')).toBe(false);
	});
});
