import { redirect } from '@sveltejs/kit';

// The start page is the landing surface: recent workspaces, quick actions and
// first-run guidance before the user chooses a destination.
export const load = (): never => {
	redirect(307, '/start');
};
