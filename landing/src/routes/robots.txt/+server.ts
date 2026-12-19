export function GET({ url }) {
	const siteUrl = url.origin.replace(/\/+$/, '');
	const body = `# allow crawling everything by default
User-agent: *
Disallow:

Sitemap: ${siteUrl}/sitemap.xml
`;
	return new Response(body, {
		headers: {
			'Content-Type': 'text/plain; charset=utf-8',
			'Cache-Control': 'public, max-age=3600'
		}
	});
}
