import { allDocs, docAsMarkdown } from '$lib/docs';

export function GET({ url }) {
	const body = allDocs(url.origin)
		.map((d) => docAsMarkdown(d, url.origin))
		.join('\n\n');
	return new Response(body, {
		headers: {
			'Content-Type': 'text/plain; charset=utf-8',
			'Cache-Control': 'public, max-age=300'
		}
	});
}
