import { PAGES } from '$lib/docs';

export function GET({ url }) {
	const siteUrl = url.origin.replace(/\/+$/, '');
	const pages = [
		{ path: '/', changefreq: 'daily', priority: '1.0' },
		...PAGES.map((p) => ({
			path: p.slug ? `/docs/${p.slug}` : '/docs',
			changefreq: 'weekly',
			priority: p.slug ? '0.7' : '0.8'
		})),
		{ path: '/llms.txt', changefreq: 'weekly', priority: '0.5' },
		{ path: '/llms-full.txt', changefreq: 'weekly', priority: '0.5' }
	];

	const sitemap = `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
	${pages
		.map(
			(page) => `
	<url>
		<loc>${siteUrl}${page.path}</loc>
		<changefreq>${page.changefreq}</changefreq>
		<priority>${page.priority}</priority>
	</url>`
		)
		.join('')}
</urlset>`;

	return new Response(sitemap, {
		headers: {
			'Content-Type': 'application/xml; charset=utf-8',
			'Cache-Control': 'max-age=0, s-maxage=3600'
		}
	});
}
