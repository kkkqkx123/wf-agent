import { describe, expect, it } from 'vitest';
import {
	isWfUri,
	parentDirOf,
	relPathFromWfUri,
	rootRelForSession,
	wfUriForRelPath,
} from './lsp-uri';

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

describe('parentDirOf', () => {
	it('returns the directory portion', () => {
		expect(parentDirOf('src/main.rs')).toBe('src');
		expect(parentDirOf('a/b/c.rs')).toBe('a/b');
		expect(parentDirOf('main.rs')).toBe('');
	});
});

describe('rootRelForSession', () => {
	it('relativizes roots under the connection directory', () => {
		expect(rootRelForSession('/srv/repo', '/srv/repo')).toBe('');
		expect(rootRelForSession('/srv/repo', '/srv/repo/crates/app')).toBe('crates/app');
		expect(rootRelForSession('/srv/repo/', '/srv/repo/crates/app')).toBe('crates/app');
	});

	it('keeps foreign roots opaque', () => {
		expect(rootRelForSession('/srv/repo', '/elsewhere/x')).toBe('/elsewhere/x');
		expect(rootRelForSession('', '/srv/repo')).toBe('/srv/repo');
	});
});
