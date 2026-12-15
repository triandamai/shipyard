<script lang="ts">
	import { page } from '$app/state';
	import { PageHeader, Tabs } from '$lib/components/ui';

	let { children } = $props();

	const tabs = [
		{ id: '/admin/traefik/settings', label: 'Settings',    href: '/admin/traefik/settings' },
		{ id: '/admin/traefik/static',   label: 'Static File', href: '/admin/traefik/static' },
		{ id: '/admin/traefik/dynamic',  label: 'Dynamic Dir', href: '/admin/traefik/dynamic' }
	];

	let activeTab = $derived(
		tabs.find((t) => page.url.pathname === t.href || page.url.pathname.startsWith(t.href + '/'))?.id ?? tabs[0].id
	);
</script>

<div class="p">
	<PageHeader
		title="Traefik Proxy"
		subtitle="Ingress proxy configuration, static bootstrap YAML, and dynamic route definitions."
	/>

	<div class="toolbar">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="Traefik configuration tabs" />
	</div>

	{@render children()}
</div>

<style>
	.p { max-width: 880px; margin: 0 auto; padding: 12px 8px 36px; width: 100%; }
	.toolbar { margin-bottom: 18px; overflow-x: auto; }

	@media (max-width: 640px) {
		.p { padding: 8px 0 24px; }
	}
</style>
