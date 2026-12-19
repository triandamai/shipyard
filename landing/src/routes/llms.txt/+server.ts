import { allDocs } from '$lib/docs';

// https://llmstxt.org — an index a model can read to find the right page.
export function GET({ url }) {
	const siteUrl = url.origin.replace(/\/+$/, '');
	const lines = [
		'# Shipyard',
		'',
		'> Shipyard is an open-source, self-hosted platform for deploying containers to your own servers on Docker Swarm: git and image deploys, automatic HTTPS through Traefik, persistent volumes, a live topology canvas, edge functions, sandbox apps and a built-in OCI registry.',
		'',
		'Every page below is plain Markdown. `/llms-full.txt` holds all of them in one file.',
		'',
		'## Docs',
		'',
		...allDocs(siteUrl).map((d) => `- [${d.title}](${siteUrl}${d.mdPath}): ${d.description}`),
		'',
		'## For coding agents',
		'',
		`- [Nomi integration](${siteUrl}/docs/nomi.md): implementing a platform on top of Shipyard (org provisioning, dev databases, secrets, publish, environments, webhooks). Read it whole before writing integration code.`,
		'',
		'## Optional',
		'',
		`- [Full documentation](${siteUrl}/llms-full.txt): every page concatenated`,
		'- [Source code](https://github.com/triandamai/shipyard): Rust backend, SvelteKit dashboard',
		''
	];
	return new Response(lines.join('\n'), {
		headers: {
			'Content-Type': 'text/plain; charset=utf-8',
			'Cache-Control': 'public, max-age=300'
		}
	});
}
