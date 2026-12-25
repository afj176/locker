# locker.wiki

This is the source for Locker’s static GitHub Pages site. Node 20 or newer builds the HTML using only built-in modules. All fonts, artwork, icons and search data are served locally. Font licenses and the Phosphor and Octicons notices live beside the assets.

From the repository root, run the following commands.

```sh
node website/build.mjs
node --test website/test.mjs
python -m http.server 4173 --bind 127.0.0.1 --directory website/dist
```

Open [the local homepage](http://127.0.0.1:4173/). Rebuild after editing. The launcher commands in `docs/quickstart.md` supply the pinned installer URLs and SHA-256 checksums. Check those against GitHub release metadata when refreshing versions.

## Publishing

The Pages source is the root of the `gh-pages` branch. Only publish the contents of `website/dist`. Use a separate worktree for that branch, preserve the custom domain file if present, and review the diff before pushing. Keep `.nojekyll` in the branch root. All internal paths work at the repository URL and at the domain root.

The handbook in `src/handbook.mjs` uses one entry per page. The build generates navigation, search, links and a static HTML file for each entry. Keep the signed release and experimental features clearly distinguished. Run the actual quickstart with both file formats when changing examples.
