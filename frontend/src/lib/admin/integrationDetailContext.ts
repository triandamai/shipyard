import { getContext, setContext } from 'svelte';
import type { AdminOrg, AdminWebhook, Integration } from '$lib/api/types';

export const INTEGRATION_DETAIL_CTX = Symbol('admin-integration-detail');

export interface IntegrationDetailContext {
	readonly integration: Integration | null;
	readonly webhooks: AdminWebhook[];
	readonly allOrgs: AdminOrg[];
	readonly loading: boolean;
	readonly error: string | null;
	refresh: () => Promise<void>;
}

export function setIntegrationDetailContext(ctx: IntegrationDetailContext): void {
	setContext(INTEGRATION_DETAIL_CTX, ctx);
}

export function getIntegrationDetailContext(): IntegrationDetailContext {
	return getContext<IntegrationDetailContext>(INTEGRATION_DETAIL_CTX);
}

export function formatIntegrationDate(iso: string): string {
	return new Date(iso).toLocaleDateString(undefined, {
		year: 'numeric',
		month: 'short',
		day: 'numeric'
	});
}
