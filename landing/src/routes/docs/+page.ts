import { getDoc, docAsMarkdown } from '$lib/docs';

export function load({ url }) {
	const doc = getDoc('', url.origin)!;
	return { doc, markdown: docAsMarkdown(doc, url.origin) };
}
