import { redirect } from '@sveltejs/kit';

// Until Home exists (#34), the app opens on the inbox.
export function load() {
	redirect(307, '/inbox');
}
