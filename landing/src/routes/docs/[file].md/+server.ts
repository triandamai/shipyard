import { error } from '@sveltejs/kit';
import { getDocByFile, docAsMarkdown } from '$lib/docs';

export function GET({ params, url }) {
	const doc = getDocByFile(params.file, url.origin);
	if (!doc) error(404, 'No docs page with this name');
	return new Response(docAsMarkdown(doc, url.origin), {
		headers: {
			'Content-Type': 'text/markdown; charset=utf-8',
			'Cache-Control': 'public, max-age=300'
		}
	});
}
