import { m } from '#lib/paraglide/messages.js';
import type { components } from '../api/schema';
import { formatNumber } from './format';
import { locale } from './locale.svelte';

type Job = components['schemas']['JobDto'];
type Text = (inputs: { count: number; countText: string }) => string;

export interface ResyncResult {
	groups: { title: string; items: string[] }[];
	warnings: string[];
	/** Nothing was done, and nothing is left to look at. */
	upToDate: boolean;
}

/** By the names of `JobDto.counters`, in the order they are shown. */
const GROUPS: { title: () => string; counters: [string, Text][] }[] = [
	{
		title: () => m.resync_mails(),
		counters: [
			['new', m.resync_new],
			['moved', m.resync_moved],
			['read', m.resync_read],
			['gone', m.resync_gone],
			['back', m.resync_back]
		]
	},
	{
		title: () => m.resync_sorting(),
		counters: [
			['classified', m.resync_classified],
			['adopted', m.resync_adopted]
		]
	},
	{
		title: () => m.resync_tags(),
		counters: [
			['labeled', m.resync_labeled],
			['relabeled', m.resync_relabeled],
			['simulated', m.resync_simulated]
		]
	},
	{
		title: () => m.resync_forgotten(),
		counters: [
			['pruned', m.resync_pruned],
			['prune_waiting', m.resync_prune_waiting]
		]
	}
];

/** What a full resync did, without the zeros. */
export function resyncResult({ counters, failed }: Job): ResyncResult {
	const of = (name: string) => counters?.[name] ?? 0;
	const say = (count: number, text: Text) =>
		count > 0 ? [text({ count, countText: formatNumber(count, locale.current) })] : [];
	const groups = GROUPS.map(({ title, counters }) => ({
		title: title(),
		items: counters.flatMap(([name, text]) => say(of(name), text))
	})).filter(({ items }) => items.length > 0);
	const warnings = [
		...say(failed, m.resync_failed_accounts),
		// They count passes, several for one mailbox: the number would say nothing.
		...(of('inventory_cut') + of('inventory_failed') > 0 ? [m.resync_read_in_part()] : []),
		...say(of('unclassified'), m.resync_unclassified),
		...say(of('label_failed'), m.resync_label_failed),
		...say(of('label_listing_cut'), m.resync_label_listing_cut),
		...say(of('label_abandoned'), m.resync_label_abandoned)
	];
	return {
		groups,
		warnings,
		// Told by the warning about the account: not here, but all is not well.
		upToDate: groups.length + warnings.length === 0 && of('prune_suspended') === 0
	};
}
