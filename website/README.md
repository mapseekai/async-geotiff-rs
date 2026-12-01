# async-geotiff documentation site

Bilingual Hugo Extended documentation site for `async-geotiff`, built with the [OINK](https://github.com/pgsty/oink) theme. Use this guide to preview changes locally, run the CI production check, and understand deployment.

## Local preview

Requirements:

- Go 1.27 or newer
- Hugo Extended 0.165.0 or newer

```bash
cd website
hugo server
```

Open <http://localhost:1313/> (English) or <http://localhost:1313/zh/> (Chinese).

## Production check

To match CI, use Hugo Extended 0.165.0 (`hugo version`). See [`.github/workflows/docs.yml`](../.github/workflows/docs.yml).

```bash
cd website
GOWORK=off HUGO_MODULE_WORKSPACE=off \
  hugo --cleanDestinationDir --gc --minify --environment production \
  --printPathWarnings --panicOnWarning
```

OINK is pinned in `go.mod` and `go.sum`. Do not commit generated `public/`, `resources/`, `.hugo_cache/`, or `.hugo_build.lock`.

## CI and Cloudflare Pages deployment

- `.github/workflows/docs.yml` runs the strict production build above and uploads `public/` as the `async-geotiff-docs` artifact.
- `.github/workflows/cloudflare-pages.yml` deploys `website/public` to <https://async-geotiff-rs.pages.dev/> after the `Release` workflow succeeds, when a GitHub Release is published manually, or via `workflow_dispatch`. The completion trigger also handles releases created with `GITHUB_TOKEN` (whose `release` event does not trigger downstream workflows) and deploys the exact release commit.
- Required repository secret: `CLOUDFLARE_API_TOKEN` with **Account -> Cloudflare Pages -> Edit** permission. Account and project IDs are passed explicitly in the workflow.

See the [release guide](content/docs/reference/releases.md) for crate packaging and crates.io publication.
