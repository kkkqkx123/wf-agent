/** Mock routes: the read-only directory-policy registry projection. */

import { directoryPolicies } from '#lib/fixtures/directory-policies';
import type { MockRouter } from '../router';

export function registerDirectoryPolicies(router: MockRouter): void {
	// The backend answers with a bare array inside the shared envelope, so
	// the handler returns the rows directly and the client wraps them once.
	router.on('GET', '/api/v1/directory-policies', () => directoryPolicies);
}
