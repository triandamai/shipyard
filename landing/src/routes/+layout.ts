export function load({ url }) {
	return {
		origin: url.origin,
		host: url.host
	};
}
