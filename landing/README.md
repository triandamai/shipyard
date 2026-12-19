# Shipyard Landing

Marketing site, docs, `llms.txt`, and install script host for Shipyard, deployed on **Cloudflare Workers** with `@sveltejs/adapter-cloudflare` and Workers Static Assets.

All canonical links, docs URLs, `llms.txt`, `sitemap.xml`, `robots.txt`, and `og-image.svg` are resolved dynamically from the incoming request's host domain (`url.origin` / `url.host`).

## Development

```sh
npm install
npm run dev
```

`dev` and `build` automatically sync `install.sh`, `worker-setup.sh`, `update.sh`, and `patch.sh` from `../scripts/` into `static/`.

## Preview & Deploy (Cloudflare Workers)

```sh
npm run build
npm run preview   # runs wrangler dev locally
npm run deploy    # builds and runs wrangler deploy
```

## CI/CD

Deploys are handled by `.github/workflows/deploy-landing.yml`. Configure these repository secrets in GitHub:

- `CLOUDFLARE_API_TOKEN` (Workers Scripts Edit permission)
- `CLOUDFLARE_ACCOUNT_ID`
