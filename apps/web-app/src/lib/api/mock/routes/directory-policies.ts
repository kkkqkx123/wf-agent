/** Mock routes: the read-only directory-policy registry projection. */

import { directoryPolicies } from '#lib/fixtures/directory-policies';
import { okEnvelope, type MockRouter } from '../router';

export function registerDirectoryPolicies(router: MockRouter): void {
	router.on('GET', '/api/v1/directory-policies', () => okEnvelope(directoryPolicies));
}
