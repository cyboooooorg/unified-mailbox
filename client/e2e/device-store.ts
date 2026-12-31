import type { components } from '../src/lib/api/schema';

type Schemas = components['schemas'];
type Device = Schemas['DeviceDto'];

/**
 * The devices of one fake server, which the tests revoke and pair, with the answers of
 * `server/crates/http/src/devices.rs`. The first one is the caller's.
 */
export function fakeDevices(publish: (event: Schemas['EventDto']) => void) {
	let known: Device[] = [
		{
			id: 1,
			name: 'Office computer',
			created_at: '2026-01-05T09:00:00Z',
			last_seen_at: '2026-01-06T08:30:00Z',
			current: true
		},
		{
			id: 2,
			name: 'Phone',
			created_at: '2026-01-05T09:10:00Z',
			last_seen_at: null,
			current: false
		}
	];
	let next = known.length + 1;
	const codes = new Set<string>();
	/** As the server: case, spaces and hyphens do not matter. */
	const bare = (code: string) => code.toUpperCase().replace(/[\s-]/g, '');

	return {
		list: (): [number, unknown] => [200, known],
		code(): [number, unknown] {
			const code = `ABCD-${String(codes.size + 1).padStart(4, '0')}`;
			codes.add(bare(code));
			const expires_at = new Date(Date.now() + 10 * 60_000).toISOString();
			return [201, { code, expires_at } satisfies Schemas['PairingCodeDto']];
		},
		/** A code never made here pairs the caller itself, as the tests of the pairing page do. */
		pair({ code, name }: Schemas['PairingRequest']): [number, unknown] {
			let device_id = 1;
			if (codes.delete(bare(code))) {
				device_id = next++;
				known = [
					...known,
					{
						id: device_id,
						name,
						created_at: new Date().toISOString(),
						last_seen_at: null,
						current: false
					}
				];
				publish({ type: 'device_paired', device_id });
			}
			return [201, { device_id, token: 'invented-token' } satisfies Schemas['PairingResponse']];
		},
		/** `false` when there is no such device: the server answers 404. */
		revoke(id: number): boolean {
			const found = known.find((device) => device.id === id);
			if (!found) return false;
			known = known.filter((device) => device !== found);
			// The server does not tell the revoked device, whose streams it ends; this one
			// ends none, and the page signs out by itself.
			if (!found.current) publish({ type: 'device_revoked', device_id: id });
			return true;
		}
	};
}
