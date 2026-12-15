<script lang="ts">
	import { page } from '$app/state';
	import { PageHeader, Tabs } from '$lib/components/ui';

	let { children } = $props();

	const tabs = [
		{ id: '/admin/docker/containers', label: 'Containers', href: '/admin/docker/containers' },
		{ id: '/admin/docker/services',   label: 'Services',   href: '/admin/docker/services' },
		{ id: '/admin/docker/volumes',    label: 'Volumes',    href: '/admin/docker/volumes' },
		{ id: '/admin/docker/networks',   label: 'Networks',   href: '/admin/docker/networks' },
		{ id: '/admin/docker/images',     label: 'Images',     href: '/admin/docker/images' }
	];

	let activeTab = $derived(
		tabs.find((t) => page.url.pathname === t.href || page.url.pathname.startsWith(t.href + '/'))?.id ?? tabs[0].id
	);
</script>

<div class="p">
	<PageHeader
		title="Docker Engine"
		subtitle="Platform Docker daemon — containers, Swarm services, volumes, overlay networks, and images."
	/>

	<div class="toolbar">
		<Tabs {tabs} value={activeTab} variant="pill" ariaLabel="Docker resources" />
	</div>

	{@render children()}
</div>

<style>
	.p { max-width: 1080px; margin: 0 auto; padding: 12px 8px 36px; width: 100%; }
	.toolbar { margin-bottom: 18px; overflow-x: auto; }

	@media (max-width: 680px) {
		.p { padding: 8px 0 24px; }
	}
</style>
