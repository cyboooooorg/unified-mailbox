import { MediaQuery } from 'svelte/reactivity';

/** Under 600 px: a panel is a sheet at the bottom. The media queries in CSS say the same. */
export const narrow = new MediaQuery('(max-width: 599.98px)');

/** Whether the main pointer can hover: a finger cannot. */
export const hovers = new MediaQuery('(hover: hover)');
