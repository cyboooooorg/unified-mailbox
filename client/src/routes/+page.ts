import { redirect } from '@sveltejs/kit';

// Until Home exists (#34), the app opens on its settings.
export function load() {
	redirect(307, '/settings');
}
