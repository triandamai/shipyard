import { error } from '@sveltejs/kit';
import { getDoc, docAsMarkdown } from '$lib/docs';

export function load({ params, url }) {
	const doc = getDoc(params.slug, url.origin);
	if (!doc || !doc.slug) error(404, 'No docs page at this address');
	return { doc, markdown: docAsMarkdown(doc, url.origin) };
}
